//! Taking part, the reports of the days and the published files. Everything is decided from what the ledger holds, so several cores
//! on one data folder do each thing once, and one that ended in the middle is taken over.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::sync::atomic::AtomicI64;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Duration;

use async_trait::async_trait;
use futures::FutureExt;
use mixdog_app_protocol::v2::stats::StatsAwaits;
use mixdog_core_base::maintenance::MaintenanceSchedule;
use mixdog_core_base::maintenance::TaskOptions;
use mixdog_core_domains::domains::ai_account::usage::LedgerAccess;
use mixdog_ledger::ledger::UsageLedger;
use mixdog_ledger::share;
use mixdog_ledger::share::Asked;
use mixdog_ledger::share::Closed;
use mixdog_ledger::share::Control;
use mixdog_ledger::share::Counted;
use mixdog_ledger::share::DAY_MS;
use mixdog_ledger::share::Earlier;
use mixdog_ledger::share::KEPT_DAYS;
use mixdog_ledger::share::LATE_DAYS;
use mixdog_ledger::share::Measured;
use mixdog_ledger::share::Ran;
use mixdog_ledger::share::Retry;
use mixdog_ledger::share::Route;
use mixdog_ledger::share::Sealed;
use mixdog_ledger::share::Spent;
use mixdog_ledger::share::State;
use mixdog_ledger::share::Tasks;
use mixdog_ledger::share::Ticket;
use mixdog_ledger::share::Told;
use mixdog_ledger::share::Written;
use serde_json::Value;

use super::catalogue;
use super::code::Change;
use super::code::Code;
use super::published;
use super::report::AccountPlan;
use super::report::CodeRow;
use super::report::PlanRow;
use super::report::Setup;
use super::report::Tally;
use super::report::UNTOLD;
use super::report::account_plans_in;
use super::report::code_rows;
use super::report::is_measured_alike;
use super::report::plan_rows;
use super::report::plans_in;
use super::report::sent;
use super::server::Answer;
use super::server::Server;

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
/// The last requests of a day are in the ledger this long after its end.
const SETTLED: i64 = 10 * MINUTE;
/// The open day is told again, and what agents wrote is noted, after this long at the earliest.
const EVERY: i64 = HOUR;
/// What is due waits this long for a quiet moment. A PC whose tasks never pause has none.
const PATIENCE: i64 = 10 * MINUTE;
/// The report of a closed day goes out at a random time this long after the day was summed.
const SPREAD: i64 = 6 * HOUR;
/// The first wait after a failure; each further one doubles it, up to 32 times.
const RETRY: i64 = 15 * MINUTE;
/// Something another core wrote is noticed after this long at the latest.
const LONGEST_REST: i64 = HOUR;
/// Whoever joined waits for the own figures this long.
const APPEARS: i64 = 2 * MINUTE;
/// The answer to one window is also that to another which asks within this time after it.
const JUST: i64 = 2_000;
/// A look at the published file only says that this PC is on while the file held is this new; then it asks for the file, which
/// names the new models.
const FRESH: i64 = 6 * HOUR;
/// The period whose file is looked at with every check for an update, and the window opens on.
const DEFAULT: u32 = 7;
/// More than a week of late reports, and a ticket among them.
const MOST_REQUESTS: usize = 16;
/// So many rows are written at once at the most.
const WRITTEN: usize = 256;

type Failed = String;

#[allow(clippy::disallowed_types, reason = "mixdog-ledger lends its steps this connection; none is opened here")]
type Connection = mixdog_ledger::db::Connection;

/// Whose a turn was, and what it was sent with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Turn {
    pub at: i64,
    pub role: String,
    pub provider: String,
    pub model: String,
    pub effort: String,
}

/// What is kept of a session: whose work it is, of which kind, and its turns in the order they began.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Past {
    pub role: String,
    pub source: String,
    pub turns: Vec<Began>,
    /// The time and the route of the requests in its name that no message of its turns came from: summaries, titles and the like.
    pub others: Vec<(i64, i64)>,
}

/// The requests of the ledger from before the consent.
#[derive(Default)]
struct MadeBefore {
    /// Their times and routes in their order, by session.
    of: HashMap<i64, Vec<(i64, i64)>>,
    routes: HashMap<i64, Route>,
}

/// The requests in the name of one session.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Made {
    /// Their times and routes in their order, up to `until`.
    pub at: Vec<(i64, i64)>,
    pub routes: HashMap<i64, Route>,
    pub until: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Began {
    pub at: i64,
    pub turn: String,
    /// Provider, [`mixdog_agent::effort::model_key`] and effort of its requests; none where that was not kept.
    pub sent: Option<(String, String, String)>,
}

/// What the running app knows of itself.
#[async_trait]
pub trait AppFacts: Send + Sync {
    async fn setup(&self) -> Setup;
    /// The plans of the connected accounts, used or not. The limits of one that is among the `known` are not read again.
    async fn plans(&self, known: &[AccountPlan]) -> Vec<AccountPlan>;
    /// The plans of the connected accounts as they stood at each of `times`, the last of which is now.
    async fn plans_at(&self, times: &[i64]) -> Vec<Vec<AccountPlan>>;
    /// The session and its turns since `since`, with those of the requests `made` in its name that are not its own; none where it
    /// is nobody's work.
    async fn past(&self, session: &str, since: i64, made: Made) -> Option<Past>;
    /// The turn of `session` whose change record names `checkpoint`; none where not all of it was recorded.
    async fn turn(&self, session: &str, checkpoint: &str) -> Option<Turn>;
}

pub struct Parts {
    /// [`super::SERVER`]
    pub address: String,
    /// [`super::PUBLIC_KEYS`]
    pub keys: Vec<String>,
    pub http: Arc<dyn mixdog_ai::transport::HttpSend>,
    pub ledger: Arc<dyn LedgerAccess>,
    pub app: Arc<dyn AppFacts>,
    pub code: Code,
    /// [`crate::ownership::is_new_installation`]
    pub new_installation: bool,
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
}

pub struct House {
    server: Server,
    keys: Vec<String>,
    ledger: Arc<dyn LedgerAccess>,
    app: Arc<dyn AppFacts>,
    code: Code,
    new_installation: bool,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// Who holds the ledger's lease.
    id: String,
    /// One talk with the server at a time.
    talking: tokio::sync::Semaphore,
    fetching: tokio::sync::Semaphore,
    fetched: Mutex<BTreeMap<u32, Fetched>>,
    /// Nothing is due before.
    rest: AtomicI64,
    /// The open day is not told of before.
    pub(super) open_rest: AtomicI64,
    /// How many tasks had ended when the first to be told of was waited for; `u64::MAX` when none is.
    ends: AtomicU64,
    /// When the server last answered for the published file of a period; the ledger has it only of an answer that changed it.
    answered: Mutex<BTreeMap<u32, i64>>,
}

/// The last time a window had the file of a period asked for.
#[derive(Clone, Copy, Default)]
struct Fetched {
    count: u64,
    ended: i64,
    reached: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Standing {
    /// There is a server: the statistics can be shown and joined.
    pub offered: bool,
    /// When the person began taking part.
    pub since: Option<i64>,
    pub awaits: Option<StatsAwaits>,
}

/// The published figures of a period, as they were last fetched.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Figures {
    pub figures: Option<Value>,
    /// When the server last said that they are the newest.
    pub checked_at: Option<i64>,
    /// The server did not answer now.
    pub unreachable: bool,
}

/// The next report, as far as it is known.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Next {
    /// `YYYY-MM-DD`, UTC.
    pub day: String,
    pub body: String,
    /// The day is over and `body` is sent as it is; otherwise it still grows.
    pub closed: bool,
}

/// What is to be asked of the server next.
enum Step {
    /// For the consent of this epoch.
    Ticket(String),
    Report {
        state: Box<State>,
        ticket: Ticket,
        report: Report,
    },
}

enum Report {
    Closed(i64, Sealed),
    Open(Told),
}

/// A report of the open day that differs from the `last` one the server took.
struct Draft {
    epoch: String,
    last: Option<u64>,
    /// Without its revision, which it gets as it is sent.
    told: Told,
}

fn day_text(day: i64) -> String {
    chrono::DateTime::from_timestamp_millis(day * DAY_MS).map(|at| at.format("%Y-%m-%d").to_string()).unwrap_or_default()
}

fn failed(error: impl std::fmt::Display) -> Failed {
    error.to_string()
}

fn some_of(span: i64) -> i64 {
    rand::random_range(0..=span)
}

/// The last day that is over. The server's clock is known from the answer that brought the ticket; before that it may be a
/// day behind.
fn closed_day(state: &State, now: i64) -> i64 {
    state.day_of(now - SETTLED) - if state.ticket.is_some() { 1 } else { 2 }
}

/// The day whose report still grows, by a clock that may be up to a minute ahead of the server's; not one before the consent.
fn open_day(state: &State, now: i64) -> i64 {
    state.day_of((now - MINUTE).max(state.since))
}

fn rests(until: &AtomicI64, now: i64) -> bool {
    let until = until.load(Ordering::Relaxed);
    // A rest longer than any was set by a clock that has been changed since.
    now < until && until - now <= LONGEST_REST
}

/// The row of an earlier request with the agent, the effort and the task it was for; none for what is nobody's work.
fn placed(sessions: &mut HashMap<i64, Option<Past>>, Earlier { at, session, route, abandoned, source, row, .. }: Earlier) -> Option<Counted> {
    let row = Counted { thread: String::new(), effort: UNTOLD.to_owned(), ..row };
    // These two have no session of their own, and their effort is not kept.
    let helper = match source.as_str() {
        "explore" => Some("explore"),
        "native-web-search" => Some("web-search"),
        // Sent for no session.
        "" => return None,
        _ => None,
    };
    if let Some(role) = helper {
        return Some(Counted { role: role.to_owned(), ..row });
    }
    let past = sessions.get_mut(&session)?.as_mut().filter(|past| past.source == source)?;
    let began = past.turns[..past.turns.partition_point(|turn| turn.at <= at)].last()?;
    let (role, turn) = (past.role.clone(), began.turn.clone());
    let other = past.others.iter().position(|other| *other == (at, route)).map(|other| past.others.swap_remove(other)).is_some();
    if other || abandoned {
        // One that was answered is another's. One that broke off, or was given up, may be the task's: nothing tells.
        let unused = row.failed && row.tokens.is_none() && row.usd.is_none_or(|usd| usd == 0.0);
        let answered = !abandoned && row.request && !row.failed;
        return (!answered && !unused).then_some(Counted { role, turn, request: false, ..row });
    }
    let sent = began.sent.as_ref().filter(|(provider, model, _)| *provider == row.provider && catalogue::is_model(provider, &row.model, model));
    let effort = sent.map_or(row.effort, |(.., effort)| effort.clone());
    Some(Counted { role, turn, effort, ..row })
}

/// The plans whose limits were read last, while what a percent of them is worth holds: a day, and until an update measures it
/// another way.
fn known_plans(last: Option<&Told>, now: i64) -> Vec<AccountPlan> {
    let last = last.filter(|last| (0..DAY_MS).contains(&(now - last.planned)) && is_measured_alike(&last.body));
    let mut known = last.map(|last| account_plans_in(&last.plans)).unwrap_or_default();
    // An earlier build kept no account with them.
    known.retain(|plan| !plan.account.is_empty());
    known
}

fn next_step(control: &Control, now: i64) -> Option<Step> {
    let state = control.state.clone()?;
    let Some(ticket) = state.ticket.clone() else { return Some(Step::Ticket(state.epoch)) };
    let (day, report) = control.reports.iter().find(|(_, report)| report.due <= now)?;
    Some(Step::Report { state: Box::new(state), ticket, report: Report::Closed(*day, report.clone()) })
}

impl House {
    pub fn new(parts: Parts) -> Arc<Self> {
        let Parts { address, keys, http, ledger, app, code, new_installation, now } = parts;
        if !address.is_empty() {
            mixdog_rt::uses::offer();
        }
        Arc::new(Self {
            server: Server { address, http },
            keys,
            ledger,
            app,
            code,
            new_installation,
            now,
            id: format!("{:032x}", rand::random::<u128>()),
            talking: tokio::sync::Semaphore::new(1),
            fetching: tokio::sync::Semaphore::new(1),
            fetched: Mutex::default(),
            rest: AtomicI64::new(0),
            open_rest: AtomicI64::new(0),
            ends: AtomicU64::new(u64::MAX),
            answered: Mutex::default(),
        })
    }

    pub fn offered(&self) -> bool {
        !self.server.address.is_empty()
    }

    async fn ledger(&self) -> Result<Arc<UsageLedger>, Failed> {
        self.ledger.ledger().await.map_err(failed)
    }

    async fn read<T: Send + 'static>(
        &self,
        waited_for: bool,
        step: impl FnOnce(&Connection) -> mixdog_ledger::error::Result<T> + Send + 'static,
    ) -> Result<T, Failed> {
        self.ledger().await?.reader.share(waited_for, step).await.map_err(failed)
    }

    async fn control(&self, waited_for: bool) -> Result<Control, Failed> {
        self.read(waited_for, share::control).await
    }

    async fn write<T: Send + 'static>(&self, step: impl FnOnce(&mut Connection) -> mixdog_ledger::error::Result<T> + Send + 'static) -> Result<T, Failed> {
        self.ledger().await?.writer.share(step).await.map_err(failed)
    }

    pub async fn standing(&self) -> Result<Standing, Failed> {
        if !self.offered() {
            return Ok(Standing::default());
        }
        let Some(state) = self.control(true).await?.state else { return Ok(Standing { offered: true, ..Standing::default() }) };
        let waits = (0..APPEARS).contains(&((self.now)() - state.since));
        let awaits = waits.then_some(if state.told.is_none() { StatsAwaits::Report } else { StatsAwaits::File });
        Ok(Standing { offered: true, since: Some(state.since), awaits })
    }

    /// Takes part from now on, or no more. What is asked of the server for it goes on behind the answer; for leaving, nothing is.
    pub async fn set_sharing(self: &Arc<Self>, on: bool) -> Result<Standing, Failed> {
        let now = (self.now)();
        if !self.offered() {
            return Ok(Standing::default());
        }
        if on {
            let epoch = format!("{:032x}", rand::random::<u128>());
            self.write(move |conn| share::join(conn, &epoch, now)).await?;
        } else {
            self.write(share::leave).await?;
        }
        mixdog_rt::uses::listen(on);
        self.rest.store(0, Ordering::Relaxed);
        self.open_rest.store(0, Ordering::Relaxed);
        if on {
            let house = self.clone();
            drop(mixdog_rt::spawn("stats.talk", mixdog_rt::TaskClass::Work, async move {
                // What failed is tried again later.
                let _ = house.tell().await;
            }));
        }
        self.standing().await
    }

    /// Learns whether the person takes part before the first request is counted, so that what is used until then is noted.
    pub(super) async fn resume(&self) -> Result<(), Failed> {
        if self.control(false).await?.state.is_some() {
            mixdog_rt::uses::listen(true);
        }
        Ok(())
    }

    /// Looks for what is due, never while the app starts: the reports whether tasks run or not, all that looks at code or closes
    /// days at a quiet moment where one comes in time.
    pub fn register(self: Arc<Self>, schedule: &Arc<MaintenanceSchedule>) {
        const AFTER_START: Duration = Duration::from_secs(300);
        let house = self.clone();
        drop(mixdog_rt::spawn("stats.resume", mixdog_rt::TaskClass::Work, async move {
            // Without it the first counted request tells.
            let _ = house.resume().await;
        }));
        let options = |needs_idle, initial_delay| TaskOptions {
            interval: Duration::from_secs(60),
            initial_delay,
            on_error: Some(Arc::new(|error: &str| tracing::warn!(error, "[stats] the shared statistics wait for a later try"))),
            needs_idle,
        };
        let now = (self.now)();
        // Joining ends this rest.
        self.open_rest.store(now + AFTER_START.as_millis() as i64, Ordering::Relaxed);
        let house = self.clone();
        let tell = move || {
            let house = house.clone();
            async move { house.tell().await }.boxed()
        };
        schedule.register_task("shared-stats-open-day", Arc::new(tell), options(false, Duration::ZERO), now);
        let house = self.clone();
        let tick = move || {
            let house = house.clone();
            async move { house.tick().await }.boxed()
        };
        schedule.register_task("shared-stats", Arc::new(tick), options(true, AFTER_START), now);
        let overdue = move || {
            let house = self.clone();
            async move { house.overdue().await }.boxed()
        };
        let after = AFTER_START + Duration::from_millis(PATIENCE as u64);
        schedule.register_task("shared-stats-overdue", Arc::new(overdue), options(false, after), now);
    }

    /// What no quiet moment came for in time, beside the tasks that run and whatever starts: all of it is work in the background.
    pub async fn overdue(&self) -> Result<(), Failed> {
        let now = (self.now)();
        if !self.offered() || rests(&self.rest, now) || rests(&self.rest, now - PATIENCE) {
            return Ok(());
        }
        self.rest.store(now + RETRY, Ordering::Relaxed);
        self.code.begin();
        self.round(now).await
    }

    /// What is due, at a quiet moment: a round an hour, and one when a day has ended. A task that starts ends it; the rest is done
    /// at the next quiet moment.
    pub async fn tick(&self) -> Result<(), Failed> {
        let (now, due) = ((self.now)(), self.rest.load(Ordering::Relaxed));
        if !self.offered() || rests(&self.rest, now) {
            return Ok(());
        }
        // Whatever fails below is not tried at every tick.
        self.rest.store(now + RETRY, Ordering::Relaxed);
        let (started, stop) = (mixdog_rt::uses::next_start(), self.code.begin());
        let mut round = std::pin::pin!(self.round(now));
        let done = tokio::select! {
            done = &mut round => done,
            () = started => {
                stop.cancel();
                round.await
            }
        };
        if stop.is_cancelled() {
            self.rest.store(due, Ordering::Relaxed);
            return Ok(());
        }
        done
    }

    async fn round(&self, now: i64) -> Result<(), Failed> {
        let mut control = self.control(false).await?;
        if control.state.is_none() {
            self.write(move |conn| share::age(conn, now)).await?;
        }
        if let Some(state) = control.state.clone() {
            let over = !state.earlier && closed_day(&state, now) > state.sealed;
            if over || !(0..EVERY).contains(&(now - state.noted)) {
                let since = state.noted;
                // Nothing counted, nothing written.
                if over || self.read(false, move |conn| share::any_since(conn, since)).await? {
                    self.note_code(&state, now).await?;
                }
            }
            if over {
                self.close_days(state, now).await?;
                control = self.control(false).await?;
            }
        }
        if control.retry.at <= now && next_step(&control, now).is_some() {
            self.talk(None).await?;
            control = self.control(false).await?;
        }
        // One day's figures are kept at a time, and the days before the consent still want those of the last.
        if let Some(state) = control.state.as_ref().filter(|state| state.ticket.is_some() && !state.earlier) {
            let day = open_day(state, now);
            if day > state.measured.max(state.sealed) {
                let (epoch, measured) = (state.epoch.clone(), self.measure(state, day).await?);
                self.write(move |conn| share::note_measured(conn, &epoch, &measured)).await?;
                self.open_rest.store(0, Ordering::Relaxed);
            }
        }
        self.rest.store(self.next_due(&control, now), Ordering::Relaxed);
        Ok(())
    }

    /// Tells the server of the open day: once the person takes part, with the days before, once the first task ended, once the code
    /// of the week before was looked at, and an hour after the last time.
    pub async fn tell(&self) -> Result<(), Failed> {
        let (now, ends) = ((self.now)(), mixdog_rt::uses::ends());
        if !self.offered() || (rests(&self.open_rest, now) && ends <= self.ends.load(Ordering::Relaxed)) {
            return Ok(());
        }
        // Whatever fails below is not tried at every tick.
        self.open_rest.store(now + RETRY, Ordering::Relaxed);
        self.ends.store(u64::MAX, Ordering::Relaxed);
        let mut control = self.control(false).await?;
        // The server's clock comes with the ticket, and says which day is open.
        if control.retry.at <= now && next_step(&control, now).is_some() {
            self.talk(None).await?;
            control = self.control(false).await?;
        }
        let mut read = Vec::new();
        if control.retry.at <= now && control.state.as_ref().is_some_and(|state| state.earlier) {
            read = self.earlier().await?;
            control = self.control(false).await?;
        }
        if control.retry.at <= now
            && let Some(state) = control.state.as_ref().filter(|state| !state.earlier)
            && let Some(draft) = self.draft(state, now, read).await?
        {
            self.talk(Some(draft)).await?;
            control = self.control(false).await?;
        }
        let told = control.state.as_ref().and_then(|state| state.told.as_ref());
        if told.is_some_and(|told| !told.ended) {
            self.ends.store(ends, Ordering::Relaxed);
        }
        let next = match told {
            _ if control.retry.at > now => control.retry.at,
            _ if control.state.as_ref().is_some_and(|state| state.earlier) => now,
            Some(told) if told.at + EVERY > now => told.at + EVERY,
            None if control.state.is_some() => now,
            // Joined through another core, it is noticed in time.
            _ => now + LONGEST_REST,
        };
        self.open_rest.store(next.min(now + LONGEST_REST), Ordering::Relaxed);
        Ok(())
    }

    /// Tells what was used before the consent, once: the reports of the seven days before that the ticket has none of are kept for
    /// sending, and what was used of the day it was given is counted as if the person had taken part. What an earlier consent counted
    /// of them goes in as it was counted. After a ticket was lost, the seven days before the open one are told so. Read in portions,
    /// and given up when the consent is withdrawn meanwhile. Gives the plans of today.
    async fn earlier(&self) -> Result<Vec<AccountPlan>, Failed> {
        let _one = self.talking.acquire().await.expect("semaphore is never closed");
        let plans = self.read_earlier().await;
        let id = self.id.clone();
        self.write(move |conn| share::release(conn, &id)).await?;
        plans
    }

    async fn read_earlier(&self) -> Result<Vec<AccountPlan>, Failed> {
        let Some(state) = self.awaiting(None).await? else { return Ok(Vec::new()) };
        let (first, closed) = (state.day_of(state.since).max(state.sealed + 1), state.closed.clone().unwrap_or_default());
        let until = state.since.max(state.end_of(first - 1) - 1);
        let begin = state.end_of(first - LATE_DAYS - 1);
        let before = State { sealed: first - LATE_DAYS - 1, ..state.clone() };
        let mut days = self.tallies(&before, first - 1, false).await?;
        days.retain(|day, _| !closed.contains(day));
        let counted: BTreeSet<i64> = days.keys().copied().collect();
        let mut sessions: HashMap<i64, Option<Past>> = HashMap::new();
        // A turn may have begun the day before.
        let (since, made_until) = (begin - DAY_MS, (self.now)());
        let mut made = self.made(since, made_until).await?;
        let mut from = Some(begin);
        while let Some(at) = from {
            let (rows, next) = self.read(false, move |conn| share::earlier(conn, at, until)).await?;
            let mut open = Vec::new();
            for earlier in rows {
                if !sessions.contains_key(&earlier.session) && !matches!(earlier.source.as_str(), "" | "explore" | "native-web-search") {
                    let of = made.of.remove(&earlier.session).unwrap_or_default();
                    let routes = of.iter().filter_map(|(_, route)| Some((*route, made.routes.get(route)?.clone()))).collect();
                    let past = self.app.past(&earlier.row.thread, since, Made { at: of, routes, until: made_until }).await;
                    sessions.insert(earlier.session, past);
                }
                let (at, id) = (earlier.at, earlier.id.clone());
                let Some(row) = placed(&mut sessions, earlier) else { continue };
                let day = state.day_of(at);
                if day < first {
                    if !closed.contains(&day) {
                        days.entry(day).or_default().add(row);
                    }
                } else {
                    open.push((at, id, row));
                }
            }
            if self.awaiting(Some(&state)).await?.is_none() {
                return Ok(Vec::new());
            }
            while !open.is_empty() {
                let (epoch, rows) = (state.epoch.clone(), open.split_off(open.len().saturating_sub(WRITTEN)));
                self.write(move |conn| share::count_earlier(conn, &epoch, &rows)).await?;
            }
            from = next;
        }
        days.retain(|_, tally| !tally.is_empty());
        let now = (self.now)();
        let times: Vec<i64> = days.keys().map(|day| state.end_of(*day) - 1).chain([now]).collect();
        let mut plans = self.app.plans_at(&times).await.into_iter();
        let mut reports = Vec::new();
        for ((day, tally), plans) in days.into_iter().zip(plans.by_ref()) {
            let mut plans = plan_rows(plans);
            let told = state.before.as_ref().filter(|told| told.day == day);
            if let Some(told) = told.filter(|told| is_measured_alike(&told.body)) {
                let told = plans_in(&told.body);
                plans.retain(|plan| told.iter().all(|told| told.provider != plan.provider));
                plans.extend(told);
            }
            // Which extensions and connectors were on is not known any more of a day the person did not take part.
            let setup = if told.is_some() || counted.contains(&day) { Some(self.app.setup().await) } else { None };
            let wrote = self.read(false, move |conn| share::code(conn, Some(day))).await?;
            let tasks = tally.spent(&wrote.into_iter().map(|(_, file)| file.turn).collect());
            let body = tally.report(setup.as_ref(), plans, self.code_of(&state, day).await?).body();
            reports.push((day, Closed { report: Some(Sealed { body, due: now, revision: 0 }), tasks }));
        }
        self.write(move |conn| share::tell_earlier(conn, &state.epoch, first - 1, &reports)).await?;
        Ok(plans.next().unwrap_or_default())
    }

    /// The consent whose usage before is still to be told, while it is this core that does it; with `of`, only that one.
    async fn awaiting(&self, of: Option<&State>) -> Result<Option<State>, Failed> {
        let (id, now) = (self.id.clone(), (self.now)());
        if !self.write(move |conn| share::claim(conn, &id, now)).await? {
            return Ok(None);
        }
        let state = self.control(false).await?.state;
        Ok(state.filter(|state| state.earlier && state.ticket.is_some() && of.is_none_or(|of| of.epoch == state.epoch)))
    }

    /// The requests of the ledger from `from` through `to`, without their figures.
    async fn made(&self, from: i64, to: i64) -> Result<MadeBefore, Failed> {
        let mut made = MadeBefore::default();
        let mut from = Some(from);
        while let Some(at) = from {
            let (found, next) = self.read(false, move |conn| share::made(conn, at, to)).await?;
            for share::Made { at, session, route } in found {
                made.of.entry(session).or_default().push((at, route));
            }
            from = next;
        }
        made.routes = self.read(false, share::routes).await?;
        Ok(made)
    }

    /// The report of the open day, where it is due and another than the last. Whether anything was counted since is asked first.
    /// `read` are the plans as they were just read, if they were.
    async fn draft(&self, state: &State, now: i64, read: Vec<AccountPlan>) -> Result<Option<Draft>, Failed> {
        let (day, last) = (open_day(state, now), state.told.clone());
        let early = last.as_ref().is_some_and(|last| (0..EVERY).contains(&(now - last.at)));
        let had_ended = last.as_ref().is_some_and(|last| last.ended);
        // The code of the week before is looked at once a day and told of at once.
        let measured = state.measured == day;
        let untold = measured && last.as_ref().is_some_and(|last| last.day == day && !last.code);
        let code = if untold { self.code_of(state, day).await? } else { Vec::new() };
        let of_code = untold && !code.is_empty();
        if state.ticket.is_none() || day <= state.sealed || (early && had_ended && !of_code) {
            return Ok(None);
        }
        // Written behind the requests counted so far.
        self.write(share::note_ends).await?;
        let of = state.clone();
        let rows = self.read(false, move |conn| share::rows_of(conn, &of, day)).await?;
        if !of_code && last.as_ref().is_some_and(|last| rows == if last.day == day { last.rows } else { 0 }) {
            return Ok(None);
        }
        let tally = self.tallies(&State { sealed: day - 1, ..state.clone() }, day, false).await?.remove(&day).unwrap_or_default();
        // The first task that ends after joining is told of at once. Joining itself is, with nothing counted yet.
        let ended = had_ended || tally.has_ended();
        if last.is_some() && !of_code && (tally.is_empty() || (early && !ended)) {
            return Ok(None);
        }
        let code = if untold { code } else { self.code_of(state, day).await? };
        let known = if last.is_none() { read } else { known_plans(last.as_ref(), now) };
        let planned = last.as_ref().filter(|_| !known.is_empty()).map_or(now, |last| last.planned);
        let (body, plans) = self.body_so_far(tally, code, &known).await;
        let plans = serde_json::json!({ "plans": plans }).to_string();
        if let Some(last) = last.clone().filter(|last| last.day == day && last.body == body) {
            let epoch = state.epoch.clone();
            self.write(move |conn| share::told(conn, &epoch, Told { rows, ended, code: measured, plans, planned, ..last })).await?;
            return Ok(None);
        }
        let last = last.map(|last| last.revision);
        let told = Told { day, at: now, revision: 0, rows, ended, code: measured, plans, planned, body };
        Ok(Some(Draft { epoch: state.epoch.clone(), last, told }))
    }

    /// The report of a day that is not over, and the plans in it.
    async fn body_so_far(&self, tally: Tally, code: Vec<CodeRow>, known: &[AccountPlan]) -> (String, Vec<AccountPlan>) {
        let plans = self.app.plans(known).await;
        (tally.report(Some(&self.app.setup().await), plan_rows(plans.clone()), code).body(), plans)
    }

    fn next_due(&self, control: &Control, now: i64) -> i64 {
        let mut due = vec![now + LONGEST_REST];
        if let Some(state) = &control.state {
            if state.earlier {
                due.push(control.retry.at.max(now + MINUTE));
            } else {
                if closed_day(state, now) > state.sealed {
                    return now;
                }
                due.push(state.end_of(state.day_of(now - SETTLED)) + SETTLED);
            }
            due.extend(control.reports.iter().map(|(_, report)| report.due.max(control.retry.at)));
            if state.ticket.is_none() {
                due.push(control.retry.at);
            }
        }
        due.into_iter().filter(|at| *at > now).min().unwrap_or(now)
    }

    /// Notes what agents wrote since the last time.
    async fn note_code(&self, state: &State, now: i64) -> Result<(), Failed> {
        // The record of a turn is stored in the moments after its end.
        let (from, to) = (state.noted, now - MINUTE);
        if (to..=now).contains(&from) {
            return Ok(());
        }
        let open = state.end_of(state.sealed);
        let sent = self.read(false, move |conn| share::sent(conn, open, to)).await?;
        let changes = self.code.changes(&sent, (from, to)).await;
        let known = if changes.is_empty() { Vec::new() } else { self.read(false, |conn| share::code(conn, None)).await? };
        let files = self.code.written(changes, known, |ts| state.day_of(ts)).await.ok_or("the lines agents wrote were not looked at")?;
        self.whole()?;
        let epoch = state.epoch.clone();
        self.write(move |conn| share::note_code(conn, &epoch, from, to, &files)).await
    }

    /// What was looked at is kept only where no task started meanwhile.
    fn whole(&self) -> Result<(), Failed> {
        if self.code.stopped() { Err("a task started".to_owned()) } else { Ok(()) }
    }

    /// What was measured for the reports of `day`, if it was.
    async fn code_of(&self, state: &State, day: i64) -> Result<Vec<CodeRow>, Failed> {
        let measured = if state.measured == day { self.read(false, share::measured).await?.filter(|measured| measured.day == day) } else { None };
        Ok(measured.map(|measured| code_rows(&measured.standing, &measured.tasks)).unwrap_or_default())
    }

    /// What stands of the code written `KEPT_DAYS` before `day`. It is looked at for the reports of that day alone: later it
    /// would be another figure.
    async fn measure(&self, state: &State, day: i64) -> Result<Measured, Failed> {
        let of = day - KEPT_DAYS;
        let (files, mut tasks) = self.read(false, move |conn| Ok((share::code(conn, Some(of))?, share::spent(conn, of)?))).await?;
        let (before, theirs) = self.code_before(state, of).await?;
        tasks.extend(theirs);
        let files = files.into_iter().map(|(_, file)| file).chain(before).filter(|file| tasks.contains_key(&file.turn)).collect();
        let standing = self.code.standing(files).await;
        self.whole()?;
        tasks.retain(|turn, _| standing.iter().any(|file| file.turn == *turn));
        Ok(Measured { day, standing, tasks })
    }

    /// The code agents wrote on `day` before the person took part. Whose a turn was is told only where all of it is recorded:
    /// what it took is not, and stays unsaid.
    async fn code_before(&self, state: &State, day: i64) -> Result<(Vec<Written>, Tasks), Failed> {
        // The record of a turn is stored after its end, which may be past midnight; from the consent on it is noted.
        let (from, to) = (state.end_of(day - 1), (state.end_of(day) + HOUR).min(state.since));
        if from >= to {
            return Ok(Default::default());
        }
        let mut sessions: BTreeMap<String, Vec<Ran>> = BTreeMap::new();
        for ran in self.read(false, move |conn| share::ran(conn, from - DAY_MS, to)).await? {
            sessions.entry(ran.session.clone()).or_default().push(ran);
        }
        let records = self.code.records(sessions.keys().map(String::as_str), (from, to)).await;
        let recorded: HashSet<String> = records.iter().map(|(session, ..)| session.clone()).collect();
        let (mut changes, mut tasks) = (Vec::new(), Tasks::new());
        for (session, at, record) in records {
            self.whole()?;
            let Some(checkpoint) = record.get("checkpointId").and_then(Value::as_str) else { continue };
            let until = &sessions[&session];
            let until = &until[..until.partition_point(|ran| ran.at <= at)];
            let Some(last) = until.last() else { continue };
            let turn = format!("{session}:{checkpoint}");
            let mut since = last.at;
            // The record of a turn holds what its agents wrote as well: without theirs, nobody knows whose a line is.
            let mut agents = record.get("agents").and_then(Value::as_array).into_iter().flatten();
            let known = agents.all(|agent| agent.get("sessionId").and_then(Value::as_str).is_some_and(|agent| recorded.contains(agent)));
            if known
                && state.day_of(last.at) == day
                && let Some(Turn { at, role, provider, model, effort }) = self.app.turn(&session, checkpoint).await
                && until[until.partition_point(|ran| ran.at < at)..]
                    .iter()
                    .all(|ran| ran.provider == provider && catalogue::is_model(&provider, &ran.model, &model))
            {
                since = at;
                let (provider, model) = (last.provider.clone(), last.model.clone());
                tasks.insert(turn.clone(), Spent { role, provider, model, effort, ..Spent::default() });
            }
            changes.push(Change::past(turn, since, last.at, record));
        }
        if tasks.is_empty() {
            return Ok(Default::default());
        }
        let noted = self.read(false, |conn| share::code(conn, None)).await?;
        let files = self.code.written(changes, noted, |ts| state.day_of(ts)).await.ok_or("the lines agents wrote were not looked at")?;
        Ok((files.into_iter().filter(|(of, _)| *of == day).map(|(_, file)| file).collect(), tasks))
    }

    /// The accounts for the report of a day that has just ended: as they were `read`, else as they are now.
    async fn plans_now(&self, read: Option<Vec<AccountPlan>>, known: &[AccountPlan]) -> Vec<PlanRow> {
        plan_rows(match read {
            Some(read) => read,
            None => self.app.plans(known).await,
        })
    }

    /// Sums the days that ended since the last one closed, and keeps their reports for sending.
    async fn close_days(&self, state: State, now: i64) -> Result<(), Failed> {
        let last = closed_day(&state, now);
        let mut days = self.tallies(&state, last, false).await?;
        let mut code = if last < state.day_of(state.since) {
            // Kept code is told from the day of the consent on.
            Vec::new()
        } else if state.measured == last {
            self.code_of(&state, last).await?
        } else {
            let measured = self.measure(&state, last).await?;
            code_rows(&measured.standing, &measured.tasks)
        };
        if let Some(told) = state.told.as_ref().filter(|told| (state.sealed + 1..=last).contains(&told.day)) {
            days.entry(told.day).or_default();
        }
        days.retain(|day, _| last - day < LATE_DAYS);
        let known = known_plans(state.told.as_ref(), now);
        // The days that ended while the PC was off, and that nothing was told of the way it is measured now.
        let plans_told = state.told.as_ref().filter(|told| is_measured_alike(&told.body));
        let missed: Vec<i64> = days.keys().copied().filter(|day| *day != last && plans_told.is_none_or(|told| told.day != *day)).collect();
        let mut plans_of: BTreeMap<i64, Vec<AccountPlan>> = BTreeMap::new();
        if !missed.is_empty() {
            let times: Vec<i64> = missed.iter().map(|day| state.end_of(*day) - 1).chain([now]).collect();
            plans_of.extend(missed.into_iter().chain([last]).zip(self.app.plans_at(&times).await));
        }
        let mut closed = Vec::new();
        if !code.is_empty() && !days.contains_key(&last) {
            // A day without a request tells of the accounts, and this.
            let plans = self.plans_now(plans_of.remove(&last), &known).await;
            let body = Tally::default().report(None, plans, std::mem::take(&mut code)).body();
            closed.push((last, Closed { report: Some(Sealed { body, due: now + some_of(SPREAD), revision: 0 }), ..Closed::default() }));
        }
        let mut setup = None;
        for (day, tally) in days {
            let of = state.clone();
            let (rows, code_of_day) = self.read(false, move |conn| Ok((share::rows_of(conn, &of, day)?, share::code(conn, Some(day))?))).await?;
            let tasks = tally.spent(&code_of_day.into_iter().map(|(_, file)| file.turn).collect());
            let code = if day == last { std::mem::take(&mut code) } else { self.code_of(&state, day).await? };
            let told = state.told.as_ref().filter(|told| told.day == day);
            if told.is_some_and(|told| told.rows == rows && (told.code || code.is_empty())) {
                // The server has all of it.
                closed.push((day, Closed { report: None, tasks }));
                continue;
            }
            if setup.is_none() {
                setup = Some(self.app.setup().await);
            }
            // How far a weekly limit is used up is known for now, from what was told on the day, or as it was read then.
            let plans = if day == last {
                self.plans_now(plans_of.remove(&day), &known).await
            } else if let Some(told) = plans_told.filter(|told| told.day == day) {
                plans_in(&told.body)
            } else {
                plan_rows(plans_of.remove(&day).unwrap_or_default())
            };
            let body = tally.report(setup.as_ref(), plans, code).body();
            closed.push((day, Closed { report: Some(Sealed { body, due: now + some_of(SPREAD), revision: 0 }), tasks }));
        }
        self.write(move |conn| share::seal(conn, &state.epoch, state.sealed, last, &closed)).await
    }

    /// The models that came out since this version, by the published file.
    async fn learn(&self, waited_for: bool) -> Result<(), Failed> {
        let figures = self.kept(DEFAULT, waited_for).await?.0.and_then(|file| published::open(&file, &self.keys, DEFAULT));
        catalogue::learn(figures.iter().flat_map(published::new_models));
        Ok(())
    }

    async fn tallies(&self, state: &State, last: i64, waited_for: bool) -> Result<BTreeMap<i64, Tally>, Failed> {
        self.learn(waited_for).await?;
        let state = state.clone();
        let sum = move |conn: &Connection| {
            let mut days: BTreeMap<i64, Tally> = BTreeMap::new();
            share::counted(conn, &state, last, |day, row| days.entry(day).or_default().add(row))?;
            days.retain(|_, tally| !tally.is_empty());
            Ok(days)
        };
        self.read(waited_for, sum).await
    }

    /// What the next report holds: the oldest that waits, else the open day so far, with the code of the week before once it was
    /// looked at.
    pub async fn preview(&self) -> Result<Option<Next>, Failed> {
        if !self.offered() {
            return Ok(None);
        }
        self.ledger().await?.writer.settle_writes().await;
        let control = self.control(true).await?;
        let Some(state) = control.state else { return Ok(None) };
        if let Some((day, report)) = control.reports.into_iter().next() {
            return Ok(Some(Next { day: day_text(day), body: sent(&report.body, report.revision), closed: true }));
        }
        let now = (self.now)();
        let today = state.day_of(now);
        let mut days = self.tallies(&state, today, true).await?;
        // A day that ended and is not summed yet goes first.
        let (day, tally) = days.pop_first().unwrap_or((today, Tally::default()));
        let code = self.code_of(&state, day).await?;
        let (body, _) = self.body_so_far(tally, code, &known_plans(state.told.as_ref(), now)).await;
        Ok(Some(Next { day: day_text(day), body, closed: false }))
    }

    /// Asks of the server what is due, one after the other, and tells it of the open day last, while the lease is this core's.
    async fn talk(&self, mut draft: Option<Draft>) -> Result<(), Failed> {
        let _one = self.talking.acquire().await.expect("semaphore is never closed");
        let mut new_ticket = false;
        for _ in 0..MOST_REQUESTS {
            let (id, now) = (self.id.clone(), (self.now)());
            if !self.write(move |conn| share::claim(conn, &id, now)).await? {
                break;
            }
            // Read under the lease: another core may just have done what was due.
            let control = self.control(false).await?;
            if control.retry.at > now {
                break;
            }
            let step = match next_step(&control, now) {
                Some(step) => step,
                None => match self.open_step(control.state, draft.take()).await? {
                    Some(step) => step,
                    None => break,
                },
            };
            let goes_on = match step {
                Step::Ticket(epoch) => {
                    new_ticket = true;
                    self.ask_ticket(epoch, control.retry).await?
                }
                Step::Report { state, ticket, report } => self.send(*state, ticket, report, control.retry, new_ticket).await?,
            };
            if !goes_on {
                break;
            }
        }
        let id = self.id.clone();
        self.write(move |conn| share::release(conn, &id)).await
    }

    /// The `draft` as it is sent, unless the consent, the day or what the server has of it became another since.
    async fn open_step(&self, state: Option<State>, draft: Option<Draft>) -> Result<Option<Step>, Failed> {
        let (Some(state), Some(Draft { epoch, last, told })) = (state, draft) else { return Ok(None) };
        let Some(ticket) = state.ticket.clone() else { return Ok(None) };
        let day = told.day;
        let revision = self.write(move |conn| share::revise(conn, &epoch, day, last)).await?;
        let report = |revision| Report::Open(Told { revision, ..told });
        Ok(revision.map(|revision| Step::Report { state: Box::new(state), ticket, report: report(revision) }))
    }

    fn proof(ticket: &Ticket) -> Vec<(String, String)> {
        vec![("authorization".to_owned(), format!("Bearer {}.{}", ticket.id, ticket.secret))]
    }

    async fn ask_ticket(&self, epoch: String, retry: Retry) -> Result<bool, Failed> {
        let answer = self.server.ask("POST", "/v1/tickets", Vec::new(), Vec::new()).await;
        #[derive(serde::Deserialize)]
        struct Issued {
            ticket: String,
            secret: String,
        }
        // Both stand in an address or a header.
        let word = |text: &str| !text.is_empty() && text.len() <= 100 && text.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte));
        let issued = answer
            .as_ref()
            .filter(|answer| answer.status == 201)
            .and_then(|answer| serde_json::from_slice::<Issued>(&answer.body).ok())
            .filter(|issued| word(&issued.ticket) && word(&issued.secret));
        let Some(issued) = issued else { return self.wait(epoch, None, retry, answer.as_ref()).await };
        let ticket = Ticket { id: issued.ticket, secret: issued.secret };
        let (server_now, now) = (answer.as_ref().and_then(Answer::date), (self.now)());
        self.write(move |conn| share::issued(conn, ticket, server_now, now)).await?;
        self.answered(epoch, retry).await
    }

    async fn send(&self, state: State, ticket: Ticket, report: Report, retry: Retry, new_ticket: bool) -> Result<bool, Failed> {
        let epoch = state.epoch.clone();
        let (day, body, revision) = match &report {
            Report::Closed(day, sealed) => (*day, &sealed.body, sealed.revision),
            Report::Open(told) => (told.day, &told.body, told.revision),
        };
        if state.day_of((self.now)()) - day > LATE_DAYS {
            self.write(move |conn| share::settled(conn, &epoch, day, revision)).await?;
            return Ok(true);
        }
        let closed = matches!(report, Report::Closed(..)).then_some(day);
        if closed.is_some() {
            let epoch = epoch.clone();
            if !self.write(move |conn| share::hand_over(conn, &epoch, day)).await? {
                return Ok(true);
            }
        }
        let mut headers = Self::proof(&ticket);
        headers.push(("content-type".to_owned(), "application/json".to_owned()));
        let answer = self.server.ask("PUT", &format!("/v1/reports/{}", day_text(day)), headers, sent(body, revision).into_bytes()).await;
        match answer.as_ref().map(|answer| answer.status) {
            // Taken, or refused for good.
            Some(200 | 400 | 410 | 413 | 415) => {
                let at = (self.now)();
                let done = move |conn: &mut Connection| match report {
                    Report::Closed(..) => share::settled(conn, &epoch, day, revision),
                    Report::Open(told) => share::told(conn, &epoch, Told { at, ..told }),
                };
                self.write(done).await?;
                self.follow(&state, answer.as_ref()).await?;
                self.answered(state.epoch, retry).await
            }
            // The next step asks for another ticket; a new one that is refused as well waits.
            Some(401) => {
                self.write(move |conn| share::forgotten(conn, &epoch, &ticket.id)).await?;
                if new_ticket { self.wait(state.epoch, None, retry, answer.as_ref()).await } else { Ok(true) }
            }
            _ => {
                self.follow(&state, answer.as_ref()).await?;
                self.wait(epoch, closed, retry, answer.as_ref()).await
            }
        }
    }

    async fn follow(&self, state: &State, answer: Option<&Answer>) -> Result<(), Failed> {
        let Some(server_now) = answer.and_then(Answer::date) else { return Ok(()) };
        let (epoch, now) = (state.epoch.clone(), (self.now)());
        self.write(move |conn| share::follow_clock(conn, &epoch, server_now, now)).await
    }

    /// The failures before this answer are over.
    async fn answered(&self, epoch: String, before: Retry) -> Result<bool, Failed> {
        if before != Retry::default() {
            self.write(move |conn| share::retry(conn, &epoch, None, Retry::default())).await?;
        }
        Ok(true)
    }

    /// Nothing is asked for a while, longer after each failure. `untaken` is the closed day whose report failed.
    async fn wait(&self, epoch: String, untaken: Option<i64>, before: Retry, answer: Option<&Answer>) -> Result<bool, Failed> {
        let tries = before.tries.saturating_add(1);
        let own = RETRY << (tries - 1).min(5);
        let wait = (own / 2 + some_of(own)).max(answer.map_or(0, Answer::retry_after_ms));
        let retry = Retry { at: (self.now)() + wait, tries };
        self.write(move |conn| share::retry(conn, &epoch, untaken, retry)).await?;
        Ok(false)
    }

    /// The app looks for an update: the published file is asked for with it, whether the person takes part or not. So the window
    /// opens at once, and the server counts how many PCs are on. The request says nothing but the app's version and, until the
    /// server has given a tag, whether the installation is a new one.
    pub fn look_in(self: &Arc<Self>) {
        if self.offered() {
            let house = self.clone();
            drop(mixdog_rt::spawn("stats.look", mixdog_rt::TaskClass::Work, async move { house.look().await }));
        }
    }

    /// What fails, or finds one still under way, is left to the next look.
    pub(super) async fn look(&self) {
        if let Ok(_one) = self.fetching.try_acquire() {
            let _ = self.ask_file(DEFAULT, (self.now)(), true).await;
        }
    }

    async fn kept(&self, period: u32, waited_for: bool) -> Result<(Option<String>, Option<Asked>), Failed> {
        self.read(waited_for, move |conn| share::kept(conn, period)).await
    }

    /// When the server last answered for the file of `period`, as far as it is known.
    fn answered_at(&self, period: u32, asked: Option<&Asked>) -> Option<i64> {
        let answered = self.answered.lock().unwrap_or_else(PoisonError::into_inner).get(&period).copied();
        answered.or(asked.map(|asked| asked.at))
    }

    /// Asks for the file of `period`, under `fetching`, and writes what changed. A `look` leaves it at saying that this PC is on
    /// while the file held is `FRESH`.
    async fn ask_file(&self, period: u32, now: i64, look: bool) -> Result<bool, Failed> {
        let (kept, asked) = self.kept(period, !look).await?;
        let fresh = self.answered_at(period, asked.as_ref()).is_some_and(|at| (0..FRESH).contains(&(now - at)));
        let asked = asked.unwrap_or_default();
        let minimal = look && fresh && kept.is_some() && !asked.refused;
        // The answer to a tag may be that its file is still the newest, which is no use without the file, unless it was refused.
        let tag = Some(&asked.etag).filter(|tag| !tag.is_empty() && (kept.is_some() || asked.refused));
        let mut headers = Vec::new();
        if period == DEFAULT {
            let arrival = match tag {
                Some(_) => "",
                None if self.new_installation => " new",
                None => " used",
            };
            headers.push(("user-agent".to_owned(), format!("Mixdog/{}{arrival}", mixdog_rt::app_version())));
        }
        headers.extend(tag.map(|tag| ("if-none-match".to_owned(), tag.clone())));
        if minimal {
            headers.push(("prefer".to_owned(), "return=minimal".to_owned()));
        }
        let Some(answer) = self.server.ask("GET", &format!("/v1/public/{period}.json"), headers, Vec::new()).await else { return Ok(false) };
        let etag = answer.header("etag").map_or_else(|| asked.etag.clone(), str::to_owned);
        let (file, refused) = match answer.status {
            200 => {
                let file = String::from_utf8(answer.body).ok().filter(|file| published::open(file, &self.keys, period).is_some());
                let refused = file.is_none();
                (file, refused)
            }
            // Not changed, or none made yet.
            304 | 404 => (None, asked.refused),
            _ => return Ok(false),
        };
        // Then nobody said that the file held is the newest.
        let unsaid = minimal && file.is_none();
        if file.is_some() || etag != asked.etag || refused != asked.refused {
            let at = if refused || unsaid { asked.at } else { now };
            self.write(move |conn| share::keep(conn, period, file.as_deref(), &Asked { at, etag, refused })).await?;
        }
        if refused {
            return Ok(false);
        }
        if !unsaid {
            self.answered.lock().unwrap_or_else(PoisonError::into_inner).insert(period, now);
        }
        Ok(true)
    }

    /// Asks for the newest file of `period`, unless another asked while this one waited, or just before; `false` where the server
    /// did not answer. One that did not is asked again at once.
    async fn newest(&self, period: u32) -> Result<bool, Failed> {
        let fetched = || self.fetched.lock().unwrap_or_else(PoisonError::into_inner).get(&period).copied().unwrap_or_default();
        let before = fetched().count;
        let _one = self.fetching.acquire().await.expect("semaphore is never closed");
        let (last, now) = (fetched(), (self.now)());
        if last.count != before || (last.reached && (0..JUST).contains(&(now - last.ended))) {
            return Ok(last.reached);
        }
        let reached = self.ask_file(period, now, false).await?;
        let this = Fetched { count: last.count + 1, ended: (self.now)(), reached };
        self.fetched.lock().unwrap_or_else(PoisonError::into_inner).insert(period, this);
        Ok(reached)
    }

    /// The newest figures of `period`, or those `held` without asking the server.
    pub async fn figures(&self, period: u32, held: bool) -> Result<Figures, Failed> {
        if !self.offered() {
            return Ok(Figures::default());
        }
        let unreachable = !held && !self.newest(period).await?;
        let (kept, asked) = self.kept(period, true).await?;
        let figures = kept.and_then(|file| published::open(&file, &self.keys, period));
        let checked_at = self.answered_at(period, asked.as_ref()).filter(|_| figures.is_some());
        Ok(Figures { checked_at, figures, unreachable })
    }
}
