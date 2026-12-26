//! Taking part, the day's report and the published files. Everything is decided from what the ledger holds, so several cores
//! on one data folder do each thing once, and one that ended in the middle is taken over.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::sync::atomic::AtomicI64;
use std::sync::atomic::Ordering;
use std::time::Duration;

use async_trait::async_trait;
use futures::FutureExt;
use mixdog_core_base::maintenance::MaintenanceSchedule;
use mixdog_core_base::maintenance::TaskOptions;
use mixdog_core_domains::domains::ai_account::usage::LedgerAccess;
use mixdog_ledger::ledger::UsageLedger;
use mixdog_ledger::share;
use mixdog_ledger::share::Asked;
use mixdog_ledger::share::Closed;
use mixdog_ledger::share::Control;
use mixdog_ledger::share::DAY_MS;
use mixdog_ledger::share::KEPT_DAYS;
use mixdog_ledger::share::LATE_DAYS;
use mixdog_ledger::share::Retry;
use mixdog_ledger::share::Sealed;
use mixdog_ledger::share::State;
use mixdog_ledger::share::Ticket;
use serde_json::Value;

use super::catalogue;
use super::catalogue::Id;
use super::code::Code;
use super::published;
use super::report::CodeRow;
use super::report::PlanRow;
use super::report::Setup;
use super::report::Tally;
use super::report::code_rows;
use super::server::Answer;
use super::server::Server;

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
/// The last requests of a day are in the ledger this long after its end.
const SETTLED: i64 = 10 * MINUTE;
/// A report goes out at a random time this long after its day was summed.
const SPREAD: i64 = 6 * HOUR;
/// The first wait after a failure; each further one doubles it, up to 32 times.
const RETRY: i64 = 15 * MINUTE;
/// How long a published file is shown without asking whether there is a newer one, and how long it is taken that there is none.
const FRESH: i64 = 6 * HOUR;
const NONE_FRESH: i64 = 10 * MINUTE;
/// Something another core wrote is noticed after this long at the latest.
const LONGEST_REST: i64 = HOUR;
/// What agents wrote is noted this often, so that a work tree of theirs is found before it is taken away.
const NOTE_EVERY: i64 = HOUR;
/// The period whose file is looked at with every check for an update, and the window opens on.
const DEFAULT: u32 = 7;
/// More than a week of late reports, and a ticket among them.
const MOST_REQUESTS: usize = 16;

type Failed = String;

#[allow(clippy::disallowed_types, reason = "mixdog-ledger lends its steps this connection; none is opened here")]
type Connection = mixdog_ledger::db::Connection;

/// What the running app knows of itself.
#[async_trait]
pub trait AppFacts: Send + Sync {
    async fn setup(&self) -> Setup;
    /// The plans of the subscriptions among `used`.
    async fn plans(&self, used: &[Id]) -> Vec<PlanRow>;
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
    /// Nothing is due before.
    rest: AtomicI64,
    /// When the server last answered for the published file of a period; the ledger has it only of an answer that changed it.
    answered: Mutex<BTreeMap<u32, i64>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Standing {
    /// There is a server: the statistics can be shown and joined.
    pub offered: bool,
    /// When the person began taking part.
    pub since: Option<i64>,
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

/// What the ledger says is to be asked of the server next.
enum Step {
    Drop(Ticket),
    Ticket(State),
    Report { state: State, ticket: Ticket, day: i64, body: String },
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

fn next_step(control: &Control, now: i64) -> Option<Step> {
    if let Some(ticket) = control.drops.first() {
        return Some(Step::Drop(ticket.clone()));
    }
    let state = control.state.clone()?;
    let Some(ticket) = state.ticket.clone() else { return Some(Step::Ticket(state)) };
    let (day, report) = control.reports.iter().find(|(_, report)| report.due <= now)?;
    Some(Step::Report { state, ticket, day: *day, body: report.body.clone() })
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
            rest: AtomicI64::new(0),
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
        Ok(Standing { offered: true, since: self.control(true).await?.state.map(|state| state.since) })
    }

    /// Takes part from now on, or no more. What is asked of the server for it goes on behind the answer.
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
        let house = self.clone();
        drop(mixdog_rt::spawn("stats.talk", mixdog_rt::TaskClass::Work, async move {
            // What failed is tried again at a quiet moment.
            let _ = house.talk().await;
        }));
        self.standing().await
    }

    /// Learns whether the person takes part before the first request is counted, so that what is used until then is noted.
    pub(super) async fn resume(&self) -> Result<(), Failed> {
        if self.control(false).await?.state.is_some() {
            mixdog_rt::uses::listen(true);
        }
        Ok(())
    }

    /// Looks for what is due at quiet moments, never while the app starts.
    pub fn register(self: Arc<Self>, schedule: &Arc<MaintenanceSchedule>) {
        let house = self.clone();
        drop(mixdog_rt::spawn("stats.resume", mixdog_rt::TaskClass::Work, async move {
            // Without it the first counted request tells.
            let _ = house.resume().await;
        }));
        let options = TaskOptions {
            interval: Duration::from_secs(60),
            initial_delay: Duration::from_secs(300),
            on_error: Some(Arc::new(|error| tracing::warn!(error, "[stats] the shared statistics wait for a later try"))),
            needs_idle: true,
        };
        let now = (self.now)();
        let tick = move || {
            let house = self.clone();
            async move { house.tick().await }.boxed()
        };
        schedule.register_task("shared-stats", Arc::new(tick), options, now);
    }

    /// What is due, at a quiet moment.
    pub async fn tick(&self) -> Result<(), Failed> {
        let now = (self.now)();
        let rest = self.rest.load(Ordering::Relaxed);
        // A rest longer than the longest was set by a clock that has been changed since.
        if !self.offered() || (now < rest && rest - now <= LONGEST_REST) {
            return Ok(());
        }
        // Whatever fails below is not tried at every tick.
        self.rest.store(now + RETRY, Ordering::Relaxed);
        let mut control = self.control(false).await?;
        if let Some(state) = control.state.clone() {
            let over = closed_day(&state, now) > state.sealed;
            if over || !(0..NOTE_EVERY).contains(&(now - state.noted)) {
                self.note_code(&state, now).await?;
            }
            if over {
                self.close_days(state, now).await?;
                control = self.control(false).await?;
            }
        }
        if control.retry.at <= now && next_step(&control, now).is_some() {
            self.talk().await?;
            control = self.control(false).await?;
        }
        self.rest.store(self.next_due(&control, now), Ordering::Relaxed);
        Ok(())
    }

    fn next_due(&self, control: &Control, now: i64) -> i64 {
        let mut due = vec![now + LONGEST_REST];
        if let Some(state) = &control.state {
            if closed_day(state, now) > state.sealed {
                return now;
            }
            due.push(state.end_of(state.day_of(now - SETTLED)) + SETTLED);
            due.extend(control.reports.iter().map(|(_, report)| report.due.max(control.retry.at)));
        }
        if !control.drops.is_empty() || control.state.as_ref().is_some_and(|state| state.ticket.is_none()) {
            due.push(control.retry.at);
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
        let epoch = state.epoch.clone();
        self.write(move |conn| share::note_code(conn, &epoch, from, to, &files)).await
    }

    /// What stands of the code of `day`. It is looked at for the report of one day alone: later it would be another figure.
    async fn kept_code(&self, day: i64) -> Result<Vec<CodeRow>, Failed> {
        let (files, tasks) = self.read(false, move |conn| Ok((share::code(conn, Some(day))?, share::spent(conn, day)?))).await?;
        let files = files.into_iter().map(|(_, file)| file).filter(|file| tasks.contains_key(&file.turn)).collect();
        Ok(code_rows(&self.code.standing(files).await, &tasks))
    }

    /// Sums the days that ended since the last one closed, and keeps their reports for sending.
    async fn close_days(&self, state: State, now: i64) -> Result<(), Failed> {
        let last = closed_day(&state, now);
        let mut days = self.tallies(&state, last, false).await?;
        let mut code = self.kept_code(last - KEPT_DAYS).await?;
        let mut closed = Vec::new();
        if !code.is_empty() && !days.contains_key(&last) {
            // A day without a request tells nothing but this.
            let body = Tally::default().report(None, Vec::new(), std::mem::take(&mut code)).body();
            closed.push((last, Closed { report: Some(Sealed { body, due: now + some_of(SPREAD) }), ..Closed::default() }));
        }
        days.retain(|day, _| last - day < LATE_DAYS);
        if !days.is_empty() {
            let setup = self.app.setup().await;
            for (day, tally) in days {
                // How far a weekly limit is used up is known for now alone.
                let used: Vec<Id> = tally.providers().iter().copied().filter(|_| day == last).collect();
                let plans = self.app.plans(&used).await;
                let wrote: BTreeSet<String> =
                    self.read(false, move |conn| share::code(conn, Some(day))).await?.into_iter().map(|(_, file)| file.turn).collect();
                let tasks = tally.spent(&wrote);
                let code = if day == last { std::mem::take(&mut code) } else { Vec::new() };
                closed.push((day, Closed { report: Some(Sealed { body: tally.report(Some(&setup), plans, code).body(), due: now + some_of(SPREAD) }), tasks }));
            }
        }
        self.write(move |conn| share::seal(conn, &state.epoch, state.sealed, last, &closed)).await
    }

    async fn tallies(&self, state: &State, last: i64, waited_for: bool) -> Result<BTreeMap<i64, Tally>, Failed> {
        let figures = self.kept(DEFAULT, waited_for).await?.0.and_then(|file| published::open(&file, &self.keys, DEFAULT));
        catalogue::learn(figures.iter().flat_map(published::new_models));
        let state = state.clone();
        let sum = move |conn: &Connection| {
            let mut days: BTreeMap<i64, Tally> = BTreeMap::new();
            share::counted(conn, &state, last, |day, row| days.entry(day).or_default().add(row))?;
            days.retain(|_, tally| !tally.is_empty());
            Ok(days)
        };
        self.read(waited_for, sum).await
    }

    /// What the next report holds: the oldest that waits, else the open day so far, without the code of the week before, which is
    /// looked at when the day closes.
    pub async fn preview(&self) -> Result<Option<Next>, Failed> {
        if !self.offered() {
            return Ok(None);
        }
        self.ledger().await?.writer.settle_writes().await;
        let control = self.control(true).await?;
        let Some(state) = control.state else { return Ok(None) };
        if let Some((day, report)) = control.reports.into_iter().next() {
            return Ok(Some(Next { day: day_text(day), body: report.body, closed: true }));
        }
        let today = state.day_of((self.now)());
        let mut days = self.tallies(&state, today, true).await?;
        // A day that ended and is not summed yet goes first.
        let (day, tally) = days.pop_first().unwrap_or((today, Tally::default()));
        let used: Vec<Id> = tally.providers().iter().copied().collect();
        let (setup, plans) = tokio::join!(self.app.setup(), self.app.plans(&used));
        Ok(Some(Next { day: day_text(day), body: tally.report(Some(&setup), plans, Vec::new()).body(), closed: false }))
    }

    /// Asks of the server what is due, one after the other, while the lease is this core's.
    async fn talk(&self) -> Result<(), Failed> {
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
            let Some(step) = next_step(&control, now) else { break };
            let goes_on = match step {
                Step::Drop(ticket) => self.drop_ticket(ticket, control.retry).await?,
                Step::Ticket(state) => {
                    new_ticket = true;
                    self.ask_ticket(state, control.retry).await?
                }
                Step::Report { state, ticket, day, body } => self.send(state, ticket, day, body, control.retry, new_ticket).await?,
            };
            if !goes_on {
                break;
            }
        }
        let id = self.id.clone();
        self.write(move |conn| share::release(conn, &id)).await
    }

    fn proof(ticket: &Ticket) -> Vec<(String, String)> {
        vec![("authorization".to_owned(), format!("Bearer {}.{}", ticket.id, ticket.secret))]
    }

    async fn drop_ticket(&self, ticket: Ticket, retry: Retry) -> Result<bool, Failed> {
        let answer = self.server.ask("DELETE", &format!("/v1/tickets/{}", ticket.id), Self::proof(&ticket), Vec::new()).await;
        // 401: the server knows no such ticket.
        if !answer.as_ref().is_some_and(|answer| matches!(answer.status, 204 | 401)) {
            return self.wait(retry, answer.as_ref()).await;
        }
        self.write(move |conn| share::dropped(conn, &ticket.id)).await?;
        self.answered(retry).await
    }

    async fn ask_ticket(&self, state: State, retry: Retry) -> Result<bool, Failed> {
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
        let Some(issued) = issued else { return self.wait(retry, answer.as_ref()).await };
        let epoch = state.epoch.clone();
        let ticket = Ticket { id: issued.ticket, secret: issued.secret };
        self.write(move |conn| share::issued(conn, &epoch, &ticket)).await?;
        self.follow(&state, answer.as_ref()).await?;
        self.answered(retry).await
    }

    async fn send(&self, state: State, ticket: Ticket, day: i64, body: String, retry: Retry, new_ticket: bool) -> Result<bool, Failed> {
        let epoch = state.epoch.clone();
        if state.day_of((self.now)()) - day > LATE_DAYS {
            self.write(move |conn| share::settled(conn, &epoch, day)).await?;
            return Ok(true);
        }
        let mut headers = Self::proof(&ticket);
        headers.push(("content-type".to_owned(), "application/json".to_owned()));
        let answer = self.server.ask("PUT", &format!("/v1/reports/{}", day_text(day)), headers, body.into_bytes()).await;
        match answer.as_ref().map(|answer| answer.status) {
            // Taken, or refused for good.
            Some(200 | 400 | 410 | 413 | 415) => {
                self.write(move |conn| share::settled(conn, &epoch, day)).await?;
                self.follow(&state, answer.as_ref()).await?;
                self.answered(retry).await
            }
            // The next step asks for another ticket; a new one that is refused as well waits.
            Some(401) => {
                self.write(move |conn| share::forgotten(conn, &epoch, &ticket.id)).await?;
                if new_ticket { self.wait(retry, answer.as_ref()).await } else { Ok(true) }
            }
            _ => {
                self.follow(&state, answer.as_ref()).await?;
                self.wait(retry, answer.as_ref()).await
            }
        }
    }

    async fn follow(&self, state: &State, answer: Option<&Answer>) -> Result<(), Failed> {
        let Some(server_now) = answer.and_then(Answer::date) else { return Ok(()) };
        let (epoch, now) = (state.epoch.clone(), (self.now)());
        self.write(move |conn| share::follow_clock(conn, &epoch, server_now, now)).await
    }

    /// The failures before this answer are over.
    async fn answered(&self, before: Retry) -> Result<bool, Failed> {
        if before != Retry::default() {
            self.write(|conn| share::retry(conn, Retry::default())).await?;
        }
        Ok(true)
    }

    /// Nothing is asked for a while, longer after each failure.
    async fn wait(&self, before: Retry, answer: Option<&Answer>) -> Result<bool, Failed> {
        let tries = before.tries.saturating_add(1);
        let own = RETRY << (tries - 1).min(5);
        let wait = (own / 2 + some_of(own)).max(answer.map_or(0, Answer::retry_after_ms));
        let retry = Retry { at: (self.now)() + wait, tries };
        self.write(move |conn| share::retry(conn, retry)).await?;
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
            let _ = self.ask_file(DEFAULT, (self.now)(), false).await;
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

    /// Asks for the file of `period` unless the last answer for it is `enough`; `false` when the server did not answer.
    async fn fetch(&self, period: u32, now: i64, enough: impl FnOnce(i64) -> bool) -> Result<bool, Failed> {
        let _one = self.fetching.acquire().await.expect("semaphore is never closed");
        let asked = self.kept(period, true).await?.1;
        if self.answered_at(period, asked.as_ref()).is_some_and(enough) {
            return Ok(true);
        }
        self.ask_file(period, now, true).await
    }

    /// Asks for the file of `period`, under `fetching`, and writes what changed.
    async fn ask_file(&self, period: u32, now: i64, waited_for: bool) -> Result<bool, Failed> {
        let (kept, asked) = self.kept(period, waited_for).await?;
        let asked = asked.unwrap_or_default();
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
        if file.is_some() || etag != asked.etag || refused != asked.refused {
            let at = if refused { asked.at } else { now };
            self.write(move |conn| share::keep(conn, period, file.as_deref(), &Asked { at, etag, refused })).await?;
        }
        if refused {
            return Ok(false);
        }
        self.answered.lock().unwrap_or_else(PoisonError::into_inner).insert(period, now);
        Ok(true)
    }

    /// The figures of `period` for a window that is open.
    pub async fn figures(&self, period: u32) -> Result<Figures, Failed> {
        if !self.offered() {
            return Ok(Figures::default());
        }
        let now = (self.now)();
        let fresh = if self.kept(period, true).await?.0.is_some() { FRESH } else { NONE_FRESH };
        let unreachable = !self.fetch(period, now, |asked| (0..fresh).contains(&(now - asked))).await?;
        let (kept, asked) = self.kept(period, true).await?;
        let figures = kept.and_then(|file| published::open(&file, &self.keys, period));
        let checked_at = self.answered_at(period, asked.as_ref()).filter(|_| figures.is_some());
        Ok(Figures { checked_at, figures, unreachable })
    }
}
