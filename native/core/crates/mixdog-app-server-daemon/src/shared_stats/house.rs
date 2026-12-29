//! Taking part, the reports of the days and the published files. Everything is decided from what the ledger holds, so several cores
//! on one data folder do each thing once, and one that ended in the middle is taken over.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::sync::atomic::AtomicBool;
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
use mixdog_core_session::session::sub_agent_retention::DELETE_AFTER_MS;
use mixdog_ledger::ledger::UsageLedger;
use mixdog_ledger::share;
use mixdog_ledger::share::Asked;
use mixdog_ledger::share::Basis;
use mixdog_ledger::share::Closed;
use mixdog_ledger::share::Control;
use mixdog_ledger::share::Counted;
use mixdog_ledger::share::DAY_MS;
use mixdog_ledger::share::Due;
use mixdog_ledger::share::EXACT_DAYS;
use mixdog_ledger::share::Earlier;
use mixdog_ledger::share::KEPT_DAYS;
use mixdog_ledger::share::LATE_DAYS;
use mixdog_ledger::share::Looked;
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
use mixdog_store::sqlite::TurnWorked;
use serde_json::Value;

use super::catalogue;
use super::code::Change;
use super::code::Code;
use super::code::Copied;
use super::published;
use super::published::Page;
use super::report::AccountPlan;
use super::report::CodeRow;
use super::report::MEASURE;
use super::report::Setup;
use super::report::Tally;
use super::report::UNTOLD;
use super::report::account_plans_in;
use super::report::began_at;
use super::report::code_rows;
use super::report::measure_of;
use super::report::plan_rows;
use super::report::sent;
use super::report::setup_in;
use super::report::stood;
use super::report::used_in;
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
/// Once the open day may be told again, something new is noticed after this long.
const NOTICED: i64 = 5 * MINUTE;
/// Whoever joined waits for the own figures this long.
const APPEARS: i64 = 2 * MINUTE;
/// The answer to one window is also that to another which asks within this time after it.
const JUST: i64 = 2_000;
/// So many published files are asked for at the same time, as a browser does of one server: a range has up to 90.
pub(super) const AT_ONCE: usize = 6;
/// A look at the published file only says that this PC is on while the file held is this new; then it asks for the file, which
/// names the new models.
const FRESH: i64 = 6 * HOUR;
/// The file that every look is at.
const DEFAULT: Page = Page::Period("7");
/// More than a week of late reports, and a ticket among them.
const MOST_REQUESTS: usize = 16;

type Failed = String;

#[allow(clippy::disallowed_types, reason = "mixdog-ledger lends its steps this connection; none is opened here")]
pub(super) type Connection = mixdog_ledger::db::Connection;

/// Whose a turn was, and what it was sent with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Turn {
    pub at: i64,
    /// Its own name.
    pub turn: String,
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
    /// The turn whose work the app went on with in it; the turn itself where that one is not known.
    pub of: Option<String>,
    /// Provider, [`mixdog_agent::effort::model_key`] and effort of its requests; none where that was not kept.
    pub sent: Option<(String, String, String)>,
    /// How it came to its end by itself; none where that was not kept.
    pub ended: Option<TurnWorked>,
    /// The extensions and connectors used in it over the days that are read.
    pub used: Vec<&'static str>,
}

impl Began {
    /// [`Counted::turn`] and [`Counted::part`].
    fn names(&self) -> (String, String) {
        self.of.clone().map_or_else(|| (self.turn.clone(), String::new()), |of| (of, self.turn.clone()))
    }
}

/// The plans the open day was told with last, while that says how they stand.
#[derive(Default)]
pub struct Known {
    pub plans: Vec<AccountPlan>,
    /// When they were read.
    pub at: i64,
}

impl Known {
    pub fn of(&self, account: &str) -> Option<&AccountPlan> {
        self.plans.iter().find(|plan| plan.account == account)
    }
}

/// What the running app knows of itself.
#[async_trait]
pub trait AppFacts: Send + Sync {
    /// What is on and connected; none where that cannot be read just now.
    async fn setup(&self) -> Option<Setup>;
    /// The plans of the connected accounts, used or not, as of `day`, by the last readings of their limits. What a percent of one is
    /// worth is as it is `known` while its limit has not moved since.
    async fn plans(&self, known: &Known, day: (i64, i64)) -> Vec<AccountPlan>;
    /// The plans of the connected accounts as they stood at the end of each of `days`, or do now, each day by when it begins and
    /// ends. The provider of an account without a known plan is asked for it first.
    async fn plans_at(&self, days: &[(i64, i64)]) -> Vec<Vec<AccountPlan>>;
    /// The connected accounts whose plan is known, by [`AccountPlan::account`].
    async fn named(&self) -> BTreeSet<String>;
    /// The session and its turns that began since the first of two times and were not over by the second, with those of the requests
    /// `made` in its name from then on that are not its own; none where it is nobody's work.
    async fn past(&self, session: &str, from: (i64, i64), made: Made) -> Option<Past>;
    /// The turn of `session` whose change record names `checkpoint`; none where not all of it was recorded.
    async fn turn(&self, session: &str, checkpoint: &str) -> Option<Turn>;
    /// The copy of a project the agent of `session` works in alone; none where it works in the project itself.
    async fn copied(&self, session: &str) -> Option<Copied>;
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
    /// One request for the same published file at a time.
    fetching: Mutex<BTreeMap<Page, Arc<tokio::sync::Semaphore>>>,
    /// [`AT_ONCE`]
    asking: tokio::sync::Semaphore,
    fetched: Mutex<BTreeMap<Page, Fetched>>,
    /// Nothing is due before.
    rest: AtomicI64,
    /// The open day is not told of before.
    pub(super) open_rest: AtomicI64,
    /// How many tasks had ended when the first to be told of was waited for; `u64::MAX` when none is.
    ends: AtomicU64,
    /// The ledger's stamp when nothing new was found to tell of the open day, and until when that holds while the stamp does.
    quiet: Mutex<Option<(String, i64)>>,
    /// The server could not be reached by the last look, or none was made yet.
    away: AtomicBool,
    /// The person has just joined: the days before go at once, and wait for no quiet moment.
    joined: AtomicBool,
    /// When the server last answered for a published file; the ledger has it only of an answer that changed it.
    answered: Mutex<BTreeMap<Page, i64>>,
}

/// The last time a window had a published file asked for.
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

/// Published figures, as they were last fetched.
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
    let began = past.turns.partition_point(|turn| turn.at <= at).checked_sub(1)?;
    let began = &mut past.turns[began];
    let (role, (turn, part)) = (past.role.clone(), began.names());
    let other = past.others.iter().position(|other| *other == (at, route)).map(|other| past.others.swap_remove(other)).is_some();
    if other || abandoned {
        // One that was answered is another's. One that broke off, or was given up, may be the task's: nothing tells.
        let unused = row.failed && row.tokens.is_none() && row.usd.is_none_or(|usd| usd == 0.0);
        let answered = !abandoned && row.request && !row.failed;
        return (!answered && !unused).then_some(Counted { role, turn, part, request: false, ..row });
    }
    let sent = began.sent.as_ref().filter(|(provider, model, _)| *provider == row.provider && catalogue::is_model(provider, &row.model, model));
    let effort = sent.map_or(row.effort, |(.., effort)| effort.clone());
    // Told with the first of its requests.
    let used = std::mem::take(&mut began.used).into_iter().map(str::to_owned).collect();
    Some(Counted { role, turn, part, effort, used, ..row })
}

/// The requests of the ledger over some days, as they are read, and what is known of their sessions.
struct Reading {
    begin: i64,
    until: i64,
    /// Those that are counted are left out.
    uncounted: bool,
    made: MadeBefore,
    made_until: i64,
    sessions: HashMap<i64, Option<Past>>,
    /// The turns whose end was found.
    ended: BTreeSet<String>,
}

impl Reading {
    /// A turn may have begun the day before.
    fn since(&self) -> i64 {
        self.begin - DAY_MS
    }
}

/// The plans `day` was told with last, unless an update measures what a percent of them is worth another way.
fn known_plans(last: Option<&Told>, day: i64, now: i64) -> Known {
    let last = last.filter(|last| last.day == day && last.planned <= now && measure_of(&last.body) == MEASURE);
    last.map(|last| Known { plans: account_plans_in(&last.plans), at: last.planned }).unwrap_or_default()
}

/// The accounts that `stood` on a day, by the way of `measure`, with how far their limits were used up then; what a percent of them
/// is worth is as it was `read` now for that day, and unsaid where it cannot be read and was measured another way. A plan that was not
/// known then is the one of now.
fn plans_stood(stood: &str, measure: u32, read: &[AccountPlan]) -> Vec<AccountPlan> {
    let mut plans = account_plans_in(stood);
    for plan in &mut plans {
        let same = read.iter().find(|read| read.account == plan.account);
        let stands = |usd: Option<f64>| usd.filter(|_| measure == MEASURE);
        plan.row.usd_per_pct = same.and_then(|read| read.row.usd_per_pct).or(stands(plan.row.usd_per_pct));
        plan.row.fable_usd_per_pct = same.and_then(|read| read.row.fable_usd_per_pct).or(stands(plan.row.fable_usd_per_pct));
        if let Some(read) = same.filter(|_| plan.row.tier == catalogue::NO_TIER) {
            plan.row.tier = read.row.tier;
        }
    }
    plans
}

fn rows_in(looked: &Looked) -> Vec<CodeRow> {
    code_rows(&looked.standing, &looked.tasks)
}

/// Of a day that was told with the `plans`.
fn basis(stood: String, plans: &[AccountPlan], looked: i64) -> Basis {
    let unnamed = plans.iter().filter(|plan| plan.row.tier == catalogue::NO_TIER).count();
    Basis { measure: MEASURE, stood, looked, unnamed, rows: None }
}

/// What a day is closed with.
struct Closing<'a> {
    /// When it began.
    begin: i64,
    tally: Tally,
    /// That of the day before it, where [`Tally::goes_on`].
    before: Option<&'a Tally>,
    /// That of the day after it, as far as that has gone.
    after: Option<&'a Tally>,
    /// Its tasks that wrote code, and those that did on the day before.
    wrote: [BTreeSet<String>; 2],
    setup: Option<&'a Setup>,
    plans: Vec<AccountPlan>,
    looked: Looked,
    /// It was told of before.
    told: bool,
    /// [`super::report::Report::partial`]
    partial: &'static [&'static str],
}

impl Closing<'_> {
    /// With a report that is due at `due`; none where there is nothing to tell, though code may still be found for the day.
    fn closed(self, due: i64) -> Closed {
        let Self { begin, mut tally, before, after, wrote, setup, plans, looked, told, partial } = self;
        let [wrote, wrote_before] = wrote;
        let (mut tasks, code) = (tally.spent(&wrote), rows_in(&looked));
        let tells = told || !tally.is_empty() || !code.is_empty();
        let goes_back = before.is_some_and(|before| before.goes_over(&tally, begin));
        if let Some(before) = before {
            tally.go_on(before, begin);
            // What a task took on the day before is told once: with the code it wrote then, else with that of this day.
            tasks.extend(tally.spent(&wrote.difference(&wrote_before).cloned().collect()));
        }
        if let Some(after) = after {
            tally.go_over(after, begin + DAY_MS);
        }
        let report = super::report::Report { partial, ..tally.report(setup, plan_rows(plans.clone()), code) };
        let basis = Basis { measure: if tells { MEASURE } else { 0 }, ..basis(stood(&report, &plans), &plans, looked.standing.len() as i64) };
        Closed { report: tells.then(|| Sealed { body: report.body(), due, revision: 0 }), tasks, basis, goes_back }
    }
}

/// Closes a day without use as it was `told`, which says all there is to tell of it: without another report.
fn without_use(told: &Told) -> Closed {
    let (body, plans) = (serde_json::from_str::<Value>(&told.body).unwrap_or_default(), account_plans_in(&told.plans));
    Closed { basis: basis(stood(&body, &plans), &plans, 0), ..Closed::default() }
}

/// What was on when the app `told` of it, unless that was measured another way.
fn setup_told(told: Option<&Told>) -> Option<Setup> {
    setup_in(&told.filter(|told| measure_of(&told.body) == MEASURE)?.body)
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
            fetching: Mutex::default(),
            asking: tokio::sync::Semaphore::new(AT_ONCE),
            fetched: Mutex::default(),
            rest: AtomicI64::new(0),
            open_rest: AtomicI64::new(0),
            ends: AtomicU64::new(u64::MAX),
            quiet: Mutex::default(),
            away: AtomicBool::new(true),
            joined: AtomicBool::new(false),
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
        // Joining ends these rests.
        for rest in [&self.rest, &self.open_rest] {
            rest.store(now + AFTER_START.as_millis() as i64, Ordering::Relaxed);
        }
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
        schedule.register_task("shared-stats-overdue", Arc::new(overdue), options(false, Duration::ZERO), now);
    }

    /// What no quiet moment came for in time, and all days before once the person has joined, beside the tasks that run and whatever
    /// starts: all of it is work in the background.
    pub async fn overdue(&self) -> Result<(), Failed> {
        let now = (self.now)();
        if !self.offered() {
            return Ok(());
        }
        let again = self.read(false, share::is_asked_again).await?;
        if again {
            self.write(share::again).await?;
            self.open_rest.store(0, Ordering::Relaxed);
        }
        // Either way all days are to be told.
        let joined = self.joined.swap(false, Ordering::Relaxed) || again;
        if !joined && (rests(&self.rest, now) || rests(&self.rest, now - PATIENCE)) {
            return Ok(());
        }
        self.rest.store(now + RETRY, Ordering::Relaxed);
        self.code.begin();
        let done = self.round(now, if joined { LATE_DAYS as usize } else { 1 }).await;
        self.code.end();
        // The days that are left have waited as long: the next look goes on with them.
        if self.rest.load(Ordering::Relaxed) == now {
            self.rest.store(now - PATIENCE, Ordering::Relaxed);
        }
        done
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
        let mut round = std::pin::pin!(self.round(now, LATE_DAYS as usize));
        let done = tokio::select! {
            done = &mut round => done,
            () = started => {
                stop.cancel();
                round.await
            }
        };
        self.code.end();
        if stop.is_cancelled() {
            self.rest.store(due, Ordering::Relaxed);
            return Ok(());
        }
        done
    }

    /// So many closed days at the `most` are told anew in it, and so many from before the consent looked through for code: beside the
    /// tasks that run, but for a consent just given, one, which is as much work as the report of the open day.
    async fn round(&self, now: i64, most: usize) -> Result<(), Failed> {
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
            if !state.earlier {
                self.look_again(&state, now).await?;
            }
            if over {
                self.close_days(state, now).await?;
                control = self.control(false).await?;
            }
        }
        let mut left = false;
        if let Some(mut state) = control.state.clone().filter(|state| !state.earlier) {
            for _ in 0..most {
                let Some(day) = state.back else { break };
                self.note_back(&state, day).await?;
                let Some(next) = self.control(false).await?.state.filter(|next| next.epoch == state.epoch) else { return Ok(()) };
                state = next;
            }
            self.look_again(&state, now).await?;
            let made;
            (made, left) = self.tell_anew(&state, now, most).await?;
            left |= state.back.is_some();
            if !left {
                left = self.tell_untold(&state, now, most).await?;
            }
            if made {
                self.open_rest.store(0, Ordering::Relaxed);
            }
            control = self.control(false).await?;
        }
        if control.retry.at <= now && next_step(&control, now).is_some() {
            self.talk(None).await?;
            control = self.control(false).await?;
        }
        self.rest.store(if left { now } else { self.next_due(&control, now) }, Ordering::Relaxed);
        Ok(())
    }

    /// Tells the server of the open day: once the person takes part, once the first task ended, once an update measures it another
    /// way, and an hour after the last time or, where nothing was new by then, soon after something is.
    pub async fn tell(&self) -> Result<(), Failed> {
        let (now, ends) = ((self.now)(), mixdog_rt::uses::ends());
        if !self.offered() {
            return Ok(());
        }
        // So they are of the day they came on, and there whichever core closes it.
        self.write(move |conn| share::note_ends(conn, now)).await?;
        let ended = ends > self.ends.load(Ordering::Relaxed);
        if rests(&self.open_rest, now) && !ended {
            return Ok(());
        }
        let stamp = self.ledger().await?.writer.commit_stamp().await.map_err(failed)?;
        let quiet = self.quiet.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if let Some((_, until)) = quiet.filter(|(of, until)| !ended && *of == stamp && (1..=LONGEST_REST).contains(&(until - now))) {
            self.open_rest.store((now + NOTICED).min(until), Ordering::Relaxed);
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
        if control.retry.at <= now && control.state.as_ref().is_some_and(|state| state.earlier) {
            self.earlier().await?;
            self.joined.store(true, Ordering::Relaxed);
            control = self.control(false).await?;
        }
        if control.retry.at <= now
            && let Some(state) = control.state.as_ref().filter(|state| !state.earlier)
            && let Some(draft) = self.draft(state, now).await?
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
            Some(_) => {
                *self.quiet.lock().unwrap_or_else(PoisonError::into_inner) = Some((stamp, now + LONGEST_REST));
                now + NOTICED
            }
            None if control.state.is_some() => now,
            // Joined through another core, it is noticed in time.
            None => now + LONGEST_REST,
        };
        self.open_rest.store(next.min(now + LONGEST_REST), Ordering::Relaxed);
        Ok(())
    }

    /// Counts what was used of the open day before the consent as if the person had taken part, once. The days before are told next,
    /// one by one ([`Self::tell_untold`]).
    async fn earlier(&self) -> Result<(), Failed> {
        let _one = self.talking.acquire().await.expect("semaphore is never closed");
        let counted = self.count_earlier().await;
        let id = self.id.clone();
        self.write(move |conn| share::release(conn, &id)).await?;
        counted
    }

    /// Read in portions, and given up when the consent is withdrawn meanwhile.
    async fn count_earlier(&self) -> Result<(), Failed> {
        let Some(state) = self.awaiting(None).await? else { return Ok(()) };
        let last = state.day_of(state.since).max(state.sealed + 1) - 1;
        let begin = state.end_of(last);
        // After a ticket was lost there is nothing before.
        if begin <= state.since {
            let mut reading = self.reading((begin, state.since), (self.now)(), true).await?;
            let mut from = Some(begin);
            while let Some(at) = from {
                let (rows, next) = self.portion(&mut reading, at).await?;
                if self.awaiting(Some(&state)).await?.is_none() {
                    return Ok(());
                }
                let epoch = state.epoch.clone();
                self.write(move |conn| share::count_earlier(conn, &epoch, &rows)).await?;
                from = next;
            }
        }
        self.write(move |conn| share::begin(conn, &state.epoch, last)).await
    }

    /// Makes anew the reports of the closed days that were told last by an earlier way of measuring, without code that was looked at
    /// or a plan that was learned since, or under a ticket that was lost, from what is kept of them, and keeps them for sending. Each is made once, whatever ends
    /// in the middle: a [`Basis`] has the way its report was made.
    /// Gives whether some were made, and whether some are left: for more than the `most`, a task that started, or another core.
    async fn tell_anew(&self, state: &State, now: i64, most: usize) -> Result<(bool, bool), Failed> {
        let (today, of) = (state.day_of(now), state.clone());
        let days = today - EXACT_DAYS..=today - 1;
        let read = move |conn: &Connection| Ok((share::outdated(conn, &of, MEASURE, days.clone())?, share::unnamed(conn, days)?));
        let (mut bases, mut unnamed) = self.read(false, read).await?;
        if !unnamed.is_empty() {
            let named = self.app.named().await;
            let learned = |plan: &AccountPlan| plan.row.tier == catalogue::NO_TIER && named.contains(&plan.account);
            unnamed.retain(|_, basis| account_plans_in(&basis.stood).iter().any(learned));
            bases.append(&mut unnamed);
        }
        if bases.is_empty() {
            return Ok((false, false));
        }
        let _one = self.talking.acquire().await.expect("semaphore is never closed");
        let made = self.make_anew(state, now, most, bases).await;
        let id = self.id.clone();
        self.write(move |conn| share::release(conn, &id)).await?;
        made
    }

    async fn make_anew(&self, state: &State, now: i64, most: usize, bases: BTreeMap<i64, Basis>) -> Result<(bool, bool), Failed> {
        if !self.claim().await? {
            return Ok((false, true));
        }
        self.learn(false).await?;
        let left = bases.len() > most;
        let spans: Vec<_> = bases.values().take(most).filter_map(|basis| basis.rows.map(|rows| (rows.from, rows.to))).collect();
        let plans = self.app.plans_at(&spans).await;
        let mut made = false;
        for ((day, basis), plans) in bases.into_iter().take(most).zip(plans) {
            if self.code.stopped() || !self.claim().await? {
                return Ok((made, true));
            }
            let (epoch, closed) = (state.epoch.clone(), self.anew(day, basis, &plans, now).await?);
            self.write(move |conn| share::retell(conn, &epoch, day, &closed)).await?;
            made = true;
        }
        Ok((made, left))
    }

    /// The closed `day` made anew from what is kept of it, due `now`; the plans were `read` now for that day.
    async fn anew(&self, day: i64, basis: Basis, read: &[AccountPlan], now: i64) -> Result<Closed, Failed> {
        let span = basis.rows.map_or((0, 0), |rows| (rows.from, rows.to));
        let (tally, (wrote, looked)) = (self.tally(span).await?, self.code_of(day).await?);
        let (before, after) = (self.before(&tally, span.0).await?, self.after(&tally, span.1).await?);
        let (setup, plans) = (setup_in(&basis.stood), plans_stood(&basis.stood, basis.measure, read));
        let (before, after, setup) = (before.as_ref(), after.as_ref(), setup.as_ref());
        let closing = Closing { begin: span.0, tally, before, after, wrote, setup, plans, looked, told: basis.measure > 0, partial: &[] };
        let mut closed = closing.closed(now);
        closed.basis.rows = basis.rows;
        Ok(closed)
    }

    /// Tells of the closed days the server knows nothing of and nothing counted is kept of, as the ledger, the sessions and the
    /// repositories have them: the newest first, and each as soon as it is made. Gives whether some are left.
    async fn tell_untold(&self, state: &State, now: i64, most: usize) -> Result<bool, Failed> {
        let of = state.clone();
        let (mut days, bases) = self.read(false, move |conn| Ok((share::untold(conn, &of, now)?, share::all_bases(conn)?))).await?;
        if days.is_empty() {
            return Ok(false);
        }
        let left = days.len() > most;
        days.truncate(most);
        self.learn(false).await?;
        let plans = self.app.plans_at(&days.iter().map(|day| state.span(*day)).collect::<Vec<_>>()).await;
        let mut known: Option<(i64, Tally)> = None;
        let mut later: Option<(i64, Tally)> = None;
        for (day, read) in days.into_iter().zip(plans) {
            if !self.claim().await? {
                return Ok(true);
            }
            let mut tally = match known.take() {
                Some((of, tally)) if of == day => tally,
                _ => self.used_on(state, day).await?,
            };
            let after = match later.take() {
                Some((of, tally)) if of == day + 1 => tally,
                _ if tally.is_empty() => Tally::default(),
                _ => self.used_on(state, day + 1).await?,
            };
            later = Some((day, tally.clone()));
            let (written, until) = (day - KEPT_DAYS, state.end_of(day - KEPT_DAYS) + HOUR);
            let before = self.used_on(state, written).await?;
            let (files, tasks) = self.code_before(state, written, until, &before, Vec::new()).await?;
            let then = |file: Written| {
                let due = file.due();
                (file, Some(due))
            };
            let standing = self.code.standing(files.into_iter().map(then).collect()).await;
            self.whole()?;
            let looked = Looked { standing: standing.into_iter().flatten().collect(), tasks };
            let (setup, plans) = match bases.get(&day) {
                Some(basis) => {
                    tally.use_too(used_in(&basis.stood));
                    (setup_in(&basis.stood), plans_stood(&basis.stood, basis.measure, &read))
                }
                // What was on then is not kept.
                None => (None, read),
            };
            let begin = state.span(day).0;
            // Change records go within days, and the sessions of agents after them.
            let partial: &[&str] = if begin + DELETE_AFTER_MS as i64 > now { &["code"] } else { &["code", "models", "providers"] };
            let (wrote, setup) = (Default::default(), setup.as_ref());
            let closing = Closing { begin, tally, before: Some(&before), after: Some(&after), wrote, setup, plans, looked, told: false, partial };
            let (epoch, report) = (state.epoch.clone(), closing.closed(now).report);
            if !self.write(move |conn| share::tell_untold(conn, &epoch, day, report.as_ref())).await? {
                return Ok(false);
            }
            self.talk(None).await?;
            known = Some((written, before));
        }
        Ok(left)
    }

    /// What was used on `day`, by the ledger and the sessions alone.
    async fn used_on(&self, state: &State, day: i64) -> Result<Tally, Failed> {
        let (begin, end) = state.span(day);
        let mut reading = self.reading((begin, end - 1), end - 1, false).await?;
        let (mut tally, mut from) = (Tally::default(), Some(begin));
        while let Some(at) = from {
            self.whole()?;
            let (rows, next) = self.portion(&mut reading, at).await?;
            rows.into_iter().for_each(|(.., row)| tally.add(row));
            from = next;
        }
        Ok(tally)
    }

    /// The tasks that wrote code on `day`, those that did on the day before, and what was looked at for the reports of `day`.
    async fn code_of(&self, day: i64) -> Result<([BTreeSet<String>; 2], Looked), Failed> {
        self.read(false, move |conn| Ok(([share::wrote(conn, day)?, share::wrote(conn, day - 1)?], share::looked(conn, day)?))).await
    }

    /// Takes or renews the lease on what is asked of the server.
    async fn claim(&self) -> Result<bool, Failed> {
        let (id, now) = (self.id.clone(), (self.now)());
        self.write(move |conn| share::claim(conn, &id, now)).await
    }

    /// The consent whose usage before is still to be told, while it is this core that does it; with `of`, only that one.
    async fn awaiting(&self, of: Option<&State>) -> Result<Option<State>, Failed> {
        if !self.claim().await? {
            return Ok(None);
        }
        let state = self.control(false).await?.state;
        Ok(state.filter(|state| state.earlier && state.ticket.is_some() && of.is_none_or(|of| of.epoch == state.epoch)))
    }

    /// Begins to read the requests of the ledger from `begin` through `until`; `made_until` is the last that is known of a turn.
    async fn reading(&self, (begin, until): (i64, i64), made_until: i64, uncounted: bool) -> Result<Reading, Failed> {
        // A turn whose end is counted tells it itself.
        let ended = if uncounted { self.read(false, move |conn| share::ended(conn, begin)).await? } else { BTreeSet::new() };
        let mut reading = Reading { begin, until, uncounted, made: MadeBefore::default(), made_until, sessions: HashMap::new(), ended };
        reading.made = self.made(reading.since(), made_until).await?;
        Ok(reading)
    }

    /// A portion of them from `at` on, each with its time and its id, the ends of their turns among them, and where the next one
    /// begins.
    async fn portion(&self, reading: &mut Reading, at: i64) -> Result<(Vec<(i64, String, Counted)>, Option<i64>), Failed> {
        let (begin, until, uncounted) = (reading.begin, reading.until, reading.uncounted);
        let (rows, next) = self.read(false, move |conn| share::earlier(conn, at, until, uncounted)).await?;
        let mut found = Vec::new();
        for earlier in rows {
            if !reading.sessions.contains_key(&earlier.session) && !matches!(earlier.source.as_str(), "" | "explore" | "native-web-search") {
                let of = reading.made.of.remove(&earlier.session).unwrap_or_default();
                let routes = of.iter().filter_map(|(_, route)| Some((*route, reading.made.routes.get(route)?.clone()))).collect();
                let past = self.app.past(&earlier.row.thread, (reading.since(), begin), Made { at: of, routes, until: reading.made_until }).await;
                for began in past.iter().flat_map(|past| &past.turns) {
                    if let Some(end) = began.ended.filter(|end| (begin..=until).contains(&end.at))
                        && reading.ended.insert(began.turn.clone())
                    {
                        let (turn, part) = began.names();
                        let (id, row) = Counted::end(turn, part, end.ms.map(|ms| ms as f64), end.tools);
                        found.push((end.at, id, row));
                    }
                }
                reading.sessions.insert(earlier.session, past);
            }
            let (at, id) = (earlier.at, earlier.id.clone());
            found.extend(placed(&mut reading.sessions, earlier).map(|row| (at, id, row)));
        }
        Ok((found, next))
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

    /// The report of the open day, where it is due and another than the last. Whether anything was counted since is asked first. A day
    /// is told of once without use as well: the server counts the accounts of all who take part.
    async fn draft(&self, state: &State, now: i64) -> Result<Option<Draft>, Failed> {
        let (day, last) = (open_day(state, now), state.told.clone());
        let early = last.as_ref().is_some_and(|last| (0..EVERY).contains(&(now - last.at)));
        let had_ended = last.as_ref().is_some_and(|last| last.ended);
        // A day that an update measures another way is told at once.
        let otherwise = last.as_ref().is_some_and(|last| last.day == day && measure_of(&last.body) < MEASURE);
        if state.ticket.is_none() || day <= state.sealed || (early && had_ended && !otherwise) {
            return Ok(None);
        }
        let (_, code) = self.code_of(day).await?;
        let looked = code.standing.len() as i64;
        let begun = last.as_ref().is_some_and(|last| last.day < day);
        let untold = otherwise || begun || last.as_ref().is_some_and(|last| looked != if last.day == day { last.looked } else { 0 });
        // Written behind the requests counted so far.
        self.write(move |conn| share::note_ends(conn, now)).await?;
        let of = state.clone();
        let rows = self.read(false, move |conn| share::rows_of(conn, &of, day)).await?;
        if !untold && last.as_ref().is_some_and(|last| rows == if last.day == day { last.rows } else { 0 }) {
            return Ok(None);
        }
        let tally = self.tallies(&State { sealed: day - 1, ..state.clone() }, day, false).await?.remove(&day).unwrap_or_default();
        // The first task that ends after joining is told of at once. Joining itself is, with nothing counted yet.
        let ended = had_ended || tally.has_ended();
        if last.is_some() && !otherwise && ((tally.is_empty() && !untold) || (early && !ended)) {
            return Ok(None);
        }
        let known = known_plans(last.as_ref(), day, now);
        // A day without use says nothing of the extensions, but for that of joining.
        let used = !tally.is_empty() || last.as_ref().is_none_or(|last| last.day == day && setup_in(&last.body).is_some());
        let (body, plans) = self.body_so_far(state.span(day), tally, used, rows_in(&code), &known, last.as_ref()).await?;
        let plans = serde_json::json!({ "plans": plans }).to_string();
        if let Some(last) = last.clone().filter(|last| last.day == day && last.body == body) {
            let epoch = state.epoch.clone();
            self.write(move |conn| share::told(conn, &epoch, Told { rows, ended, looked, plans, planned: now, ..last })).await?;
            return Ok(None);
        }
        let last = last.map(|last| last.revision);
        let told = Told { day, at: now, revision: 0, rows, ended, looked, plans, planned: now, body };
        Ok(Some(Draft { epoch: state.epoch.clone(), last, told }))
    }

    /// What is on, or, where that cannot be read just now, what was when the app `told` of it last; none where it did not.
    async fn setup(&self, told: Option<&Told>) -> Option<Setup> {
        self.app.setup().await.or_else(|| setup_told(told))
    }

    /// The report of a `day` that is not over, and the plans in it; `told` is the last one.
    async fn body_so_far(
        &self,
        day: (i64, i64),
        mut tally: Tally,
        used: bool,
        code: Vec<CodeRow>,
        known: &Known,
        told: Option<&Told>,
    ) -> Result<(String, Vec<AccountPlan>), Failed> {
        if let Some(before) = self.before(&tally, day.0).await? {
            tally.go_on(&before, day.0);
        }
        let plans = self.app.plans(known, day).await;
        let setup = if used { self.setup(told).await } else { None };
        Ok((tally.report(setup.as_ref(), plan_rows(plans.clone()), code).body(), plans))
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
        let changes = self.placed(self.code.changes(&sent, (from, to)).await).await;
        let known = if changes.is_empty() { Vec::new() } else { self.read(false, |conn| share::code(conn, None)).await? };
        let files = self.code.written(changes, known, |ts| state.day_of(ts)).await.ok_or("the lines agents wrote were not looked at")?;
        self.whole()?;
        let epoch = state.epoch.clone();
        self.write(move |conn| share::note_code(conn, &epoch, from, to, &files)).await
    }

    /// The `changes`, those made in a copy of a project with where that is of.
    async fn placed(&self, mut changes: Vec<Change>) -> Vec<Change> {
        for change in &mut changes {
            let Some(session) = change.session_of_copy() else { continue };
            change.copied = self.app.copied(session).await;
        }
        changes
    }

    /// What was looked at is kept only where no task started meanwhile.
    fn whole(&self) -> Result<(), Failed> {
        if self.code.stopped() { Err("a task started".to_owned()) } else { Ok(()) }
    }

    /// Looks at the noted files whose 24 hours are over, each once, however long ago that was: what of them stands now counts for the
    /// day they ended on. What was looked at of a day and a project is kept before the next.
    async fn look_again(&self, state: &State, now: i64) -> Result<(), Failed> {
        let of = state.clone();
        let mut groups: BTreeMap<(i64, String), Vec<Due>> = BTreeMap::new();
        for due in self.read(false, move |conn| share::due(conn, &of, now)).await? {
            groups.entry((due.day, due.file.project().to_owned())).or_default().push(due);
        }
        for ((day, _), files) in groups {
            let (wanted, others): (Vec<_>, Vec<_>) = files.into_iter().partition(|due| due.wanted);
            let standing = self.code.standing(wanted.iter().map(|due| (due.file.clone(), None)).collect()).await;
            self.whole()?;
            let files = wanted.into_iter().zip(standing).chain(others.into_iter().map(|due| (due, None))).collect();
            let epoch = state.epoch.clone();
            self.write(move |conn| share::note_looked(conn, &epoch, day, files)).await?;
        }
        Ok(())
    }

    /// Notes the code of `day` from before the consent, where the reports can still tell of it.
    async fn note_back(&self, state: &State, day: i64) -> Result<(), Failed> {
        let of = day + KEPT_DAYS;
        let told = of > state.sealed || self.read(false, move |conn| Ok(!share::bases(conn, |day, _| Ok(day == of))?.is_empty())).await?;
        let (files, tasks) = if told {
            // The record of a turn is stored after its end, which may be past midnight; from the consent on it is noted.
            let until = (state.end_of(day) + HOUR).min(state.since);
            let noted = self.read(false, |conn| share::code(conn, None)).await?;
            let tally = self.used_on(state, day).await?;
            self.code_before(state, day, until, &tally, noted).await?
        } else {
            Default::default()
        };
        self.whole()?;
        let epoch = state.epoch.clone();
        self.write(move |conn| share::note_back(conn, &epoch, day, &files, tasks)).await
    }

    /// The code agents wrote on `day`, of which nothing was noted then, as far as it was recorded by `to`: without the lines that are
    /// `noted` to be of others. Whose a turn was is told only where all of it is recorded; what it took is in the `tally` of the day.
    async fn code_before(&self, state: &State, day: i64, to: i64, tally: &Tally, noted: Vec<(i64, Written)>) -> Result<(Vec<Written>, Tasks), Failed> {
        let (from, _) = state.span(day);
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
            let (mut turn, mut since) = (format!("{session}:{checkpoint}"), last.at);
            // The record of a turn holds what its agents wrote as well: without theirs, nobody knows whose a line is.
            let mut agents = record.get("agents").and_then(Value::as_array).into_iter().flatten();
            let known = agents.all(|agent| agent.get("sessionId").and_then(Value::as_str).is_some_and(|agent| recorded.contains(agent)));
            if known
                && state.day_of(last.at) == day
                && let Some(Turn { at, turn: own, role, provider, model, effort }) = self.app.turn(&session, checkpoint).await
                && until[until.partition_point(|ran| ran.at < at)..]
                    .iter()
                    .all(|ran| ran.provider == provider && catalogue::is_model(&provider, &ran.model, &model))
            {
                since = at;
                if !own.is_empty() {
                    turn = tally.task_of(&own).map(str::to_owned).unwrap_or(own);
                }
                let (provider, model) = (last.provider.clone(), last.model.clone());
                tasks.insert(turn.clone(), Spent { role, provider, model, effort, ..Spent::default() });
            }
            changes.push(Change::past(session, turn, since, last.at, record));
        }
        if tasks.is_empty() {
            return Ok(Default::default());
        }
        let files = self.code.written(self.placed(changes).await, noted, |ts| state.day_of(ts)).await.ok_or("the lines agents wrote were not looked at")?;
        tasks.extend(tally.spent(&tasks.keys().cloned().collect()));
        tasks.extend(self.over_midnight(state, day, &sessions, &tasks).await?);
        let files = files.into_iter().filter(|(of, file)| *of == day && tasks.contains_key(&file.turn)).map(|(_, file)| file).collect();
        Ok((files, tasks))
    }

    /// What those of the `tasks` that wrote code on `day` took that were at work the day before already and wrote none then: with what
    /// they had taken by then.
    async fn over_midnight(&self, state: &State, day: i64, sessions: &BTreeMap<String, Vec<Ran>>, tasks: &Tasks) -> Result<Tasks, Failed> {
        let (from, _) = state.span(day);
        let mut over: BTreeSet<String> = tasks.keys().filter(|turn| began_at(turn).is_some_and(|at| at < from)).cloned().collect();
        if over.is_empty() {
            return Ok(Tasks::new());
        }
        let before = self.used_on(state, day - 1).await?;
        for (session, _, record) in self.code.records(sessions.keys().map(String::as_str), (from - DAY_MS, from)).await {
            self.whole()?;
            if let Some(checkpoint) = record.get("checkpointId").and_then(Value::as_str)
                && let Some(Turn { turn, .. }) = self.app.turn(&session, checkpoint).await
            {
                over.remove(before.task_of(&turn).unwrap_or(&turn));
            }
        }
        let mut tally = self.used_on(state, day).await?;
        tally.go_on(&before, from);
        Ok(tally.spent(&over))
    }

    /// Sums the days that ended since the last one closed, and keeps their reports for sending.
    async fn close_days(&self, state: State, now: i64) -> Result<(), Failed> {
        let last = closed_day(&state, now);
        self.write(move |conn| share::note_ends(conn, now)).await?;
        let mut days = self.tallies(&state, last, false).await?;
        for day in state.sealed + 1..=last {
            // One without a request tells of the accounts, and of this.
            if !self.read(false, move |conn| share::wrote(conn, day - KEPT_DAYS)).await?.is_empty() {
                days.entry(day).or_default();
            }
        }
        let mut closed = Vec::new();
        for told in state.all_told().filter(|told| (state.sealed + 1..=last).contains(&told.day)) {
            if days.contains_key(&told.day) || told.looked != 0 || measure_of(&told.body) != MEASURE {
                days.entry(told.day).or_default();
            } else {
                closed.push((told.day, without_use(told)));
            }
        }
        days.retain(|day, _| last - day < LATE_DAYS);
        if !days.is_empty() {
            // As the day ended: what was told of it had them as they were read during it.
            let plans = self.app.plans_at(&days.keys().map(|day| state.span(*day)).collect::<Vec<_>>()).await;
            let on = self.app.setup().await;
            for ((day, tally), mut plans) in days.into_iter().zip(plans) {
                let (begin, _) = state.span(day);
                let (before, after) = (self.before(&tally, begin).await?, self.after(&tally, begin + DAY_MS).await?);
                let (wrote, looked) = self.code_of(day).await?;
                let told = state.all_told().find(|told| told.day == day);
                // Since a day that ended a while ago other accounts may have signed in.
                if let Some(told) = told.filter(|told| day != last && measure_of(&told.body) == MEASURE) {
                    let mut stood = plans_stood(&told.plans, MEASURE, &plans);
                    // The limits it was told with may have been read long before its end.
                    for plan in &mut stood {
                        let read = plans.iter().find(|read| read.account == plan.account);
                        plan.row.week_pct = read.map_or(plan.row.week_pct, |read| read.row.week_pct);
                    }
                    plans = stood;
                }
                // As in the reports of the day while it was open.
                let used = !tally.is_empty() || told.is_some_and(|told| setup_in(&told.body).is_some());
                let setup = on.clone().or_else(|| setup_told(told.or(state.told.as_ref()))).filter(|_| used);
                let (before, after, setup) = (before.as_ref(), after.as_ref(), setup.as_ref());
                let closing = Closing { begin, tally, before, after, wrote, setup, plans, looked, told: told.is_some(), partial: &[] };
                closed.push((day, closing.closed(now + some_of(SPREAD))));
            }
        }
        self.write(move |conn| share::seal(conn, &state.epoch, state.sealed, last, &closed)).await
    }

    /// The models that came out since this version, by the published file.
    async fn learn(&self, waited_for: bool) -> Result<(), Failed> {
        let figures = self.kept(&DEFAULT, waited_for).await?.0.and_then(|file| published::open(&file, &self.keys, &DEFAULT));
        catalogue::learn(figures.iter().flat_map(published::new_models));
        Ok(())
    }

    /// What was counted from `from` up to `to`.
    async fn tally(&self, (from, to): (i64, i64)) -> Result<Tally, Failed> {
        let sum = move |conn: &Connection| {
            let mut tally = Tally::default();
            share::counted_between(conn, from, to, |_, row| tally.add(row))?;
            Ok(tally)
        };
        self.read(false, sum).await
    }

    /// What was counted on the day before that of `tally`, which began at `begin`, where a task went on from it.
    async fn before(&self, tally: &Tally, begin: i64) -> Result<Option<Tally>, Failed> {
        if tally.goes_on(begin) { self.tally((begin - DAY_MS, begin)).await.map(Some) } else { Ok(None) }
    }

    /// What was counted since the day of `tally` ended, at `end`, for the day after it.
    async fn after(&self, tally: &Tally, end: i64) -> Result<Option<Tally>, Failed> {
        if tally.is_empty() { Ok(None) } else { self.tally((end, end + DAY_MS)).await.map(Some) }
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

    /// What the next report holds: the oldest that waits, else the open day so far.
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
        let (_, code) = self.code_of(day).await?;
        let (known, told) = (known_plans(state.told.as_ref(), day, now), state.told.as_ref());
        let (body, _) = self.body_so_far(state.span(day), tally, true, rows_in(&code), &known, told).await?;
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
        let (now, named) = ((self.now)(), answer.map_or(0, Answer::retry_after_ms));
        let told = if named > 0 { now + named } else { 0 };
        let retry = Retry { at: (now + own / 2 + some_of(own)).max(told), tries, told, ..before };
        self.write(move |conn| share::retry(conn, &epoch, untaken, retry)).await?;
        Ok(false)
    }

    /// The server answered for a published file: what waits since a failure goes out soon, at a random time, as many PCs notice at
    /// once that it is back. Not before the time the server named, and once for each time it could not be reached: where the files
    /// come and the reports still fail, the waits grow as before.
    async fn reached(&self, waited_for: bool, now: i64) -> Result<(), Failed> {
        let away = self.away.swap(false, Ordering::Relaxed);
        let Some(retry) = self.read(waited_for, share::waiting).await? else { return Ok(()) };
        let at = retry.told.max(now) + some_of(RETRY);
        if (away || !retry.hastened) && at < retry.at {
            self.write(move |conn| share::hasten(conn, retry, Retry { at, hastened: true, ..retry })).await?;
            self.open_rest.fetch_min(at, Ordering::Relaxed);
        }
        Ok(())
    }

    /// The app is on, as it says every few minutes: the published file is asked for, whether the person takes part or not. So the
    /// window opens at once, and the server counts how many PCs are on. The request says nothing but the app's version and, until the
    /// server has given a tag, whether the installation is a new one.
    pub fn look_in(self: &Arc<Self>) {
        if self.offered() {
            let house = self.clone();
            drop(mixdog_rt::spawn("stats.look", mixdog_rt::TaskClass::Work, async move { house.look().await }));
        }
    }

    fn turn_of(&self, page: &Page) -> Arc<tokio::sync::Semaphore> {
        let mut fetching = self.fetching.lock().unwrap_or_else(PoisonError::into_inner);
        fetching.entry(page.clone()).or_insert_with(|| Arc::new(tokio::sync::Semaphore::new(1))).clone()
    }

    /// What fails, or finds one still under way, is left to the next look.
    pub(super) async fn look(&self) {
        if let Ok(_one) = self.turn_of(&DEFAULT).try_acquire() {
            let _slot = self.asking.acquire().await.expect("semaphore is never closed");
            let _ = self.ask_file(&DEFAULT, (self.now)(), true).await;
        }
    }

    async fn kept(&self, page: &Page, waited_for: bool) -> Result<(Option<String>, Option<Asked>), Failed> {
        let page = page.clone();
        self.read(waited_for, move |conn| share::kept(conn, page.name())).await
    }

    /// When the server last answered for the file of `page`, as far as it is known.
    fn answered_at(&self, page: &Page, asked: Option<&Asked>) -> Option<i64> {
        let answered = self.answered.lock().unwrap_or_else(PoisonError::into_inner).get(page).copied();
        answered.or(asked.map(|asked| asked.at))
    }

    /// Asks for the file of `page`, under `fetching` and `asking`, and writes what changed. A `look` leaves it at saying that this PC is on
    /// while the file held is `FRESH`.
    async fn ask_file(&self, page: &Page, now: i64, look: bool) -> Result<bool, Failed> {
        let (kept, asked) = self.kept(page, !look).await?;
        let fresh = self.answered_at(page, asked.as_ref()).is_some_and(|at| (0..FRESH).contains(&(now - at)));
        let asked = asked.unwrap_or_default();
        let minimal = look && fresh && kept.is_some() && !asked.refused;
        // The answer to a tag may be that its file is still the newest, which is no use without the file, unless it was refused.
        let tag = Some(&asked.etag).filter(|tag| !tag.is_empty() && (kept.is_some() || asked.refused));
        let mut headers = Vec::new();
        if *page == DEFAULT {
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
        let Some(answer) = self.server.ask("GET", &format!("/v1/public/{}.json", page.name()), headers, Vec::new()).await else {
            self.away.store(true, Ordering::Relaxed);
            return Ok(false);
        };
        let etag = answer.header("etag").map_or_else(|| asked.etag.clone(), str::to_owned);
        // The server's clock decides, and only what it says once the day is settled is the last of it.
        let for_good = answer.date().is_some_and(|at| page.is_settled(at));
        let (file, refused) = match answer.status {
            200 => {
                let file = String::from_utf8(answer.body).ok().filter(|file| published::open(file, &self.keys, page).is_some());
                let refused = file.is_none();
                (file, refused)
            }
            304 => (None, asked.refused),
            // None made yet, or none ever.
            404 => (None, asked.refused && !for_good),
            _ => {
                self.away.store(true, Ordering::Relaxed);
                return Ok(false);
            }
        };
        let settled = (for_good && !refused).then_some(answer.status != 404);
        self.reached(!look, now).await?;
        // Then nobody said that the file held is the newest.
        let unsaid = minimal && file.is_none();
        if file.is_some() || etag != asked.etag || refused != asked.refused || settled != asked.settled {
            let at = if refused || unsaid { asked.at } else { now };
            let page = page.clone();
            self.write(move |conn| share::keep(conn, page.name(), file.as_deref(), &Asked { at, etag, refused, settled })).await?;
        }
        if refused {
            return Ok(false);
        }
        if !unsaid {
            self.answered.lock().unwrap_or_else(PoisonError::into_inner).insert(page.clone(), now);
        }
        Ok(true)
    }

    /// Asks for the newest file of `page`, unless another asked while this one waited, or just before; `false` where the server
    /// did not answer. One that did not is asked again at once.
    async fn newest(&self, page: &Page) -> Result<bool, Failed> {
        let fetched = || self.fetched.lock().unwrap_or_else(PoisonError::into_inner).get(page).copied().unwrap_or_default();
        let before = fetched().count;
        let turn = self.turn_of(page);
        let _one = turn.acquire().await.expect("semaphore is never closed");
        let last = fetched();
        if last.count != before || (last.reached && (0..JUST).contains(&((self.now)() - last.ended))) {
            return Ok(last.reached);
        }
        let _slot = self.asking.acquire().await.expect("semaphore is never closed");
        let reached = self.ask_file(page, (self.now)(), false).await?;
        let this = Fetched { count: last.count + 1, ended: (self.now)(), reached };
        self.fetched.lock().unwrap_or_else(PoisonError::into_inner).insert(page.clone(), this);
        Ok(reached)
    }

    /// The figures of `page` this PC has, and whether they, or that there are none, stay so for good.
    async fn here(&self, page: &Page) -> Result<(Figures, bool), Failed> {
        let (kept, asked) = self.kept(page, true).await?;
        let figures = kept.and_then(|file| published::open(&file, &self.keys, page));
        let checked_at = self.answered_at(page, asked.as_ref()).filter(|_| figures.is_some());
        let settled = asked.and_then(|asked| asked.settled).is_some_and(|has_file| has_file == figures.is_some());
        Ok((Figures { checked_at, figures, unreachable: false }, settled))
    }

    /// The newest figures of `page`, or those `held` without asking the server. It is not asked for a day that is settled here.
    pub async fn figures(&self, page: &Page, held: bool) -> Result<Figures, Failed> {
        if !self.offered() {
            return Ok(Figures::default());
        }
        if held || matches!(page, Page::Day(_)) {
            let (figures, settled) = self.here(page).await?;
            if held || settled {
                return Ok(figures);
            }
        }
        let unreachable = !self.newest(page).await?;
        Ok(Figures { unreachable, ..self.here(page).await?.0 })
    }
}
