use serde_json::Map;
use serde_json::Value;

use crate::bucket::Amount;
use crate::bucket::Bucket;
use crate::db::Connection;
use crate::db::params;
use crate::error::LedgerError;
use crate::error::Result;
use crate::measure::NO_USAGE_COST_SOURCE;
use crate::measure::Ordered;
use crate::measure::SpeedTier;
use crate::measure::day_text_sql;
use crate::measure::input_unknown_sql;
use crate::measure::is_conversation_source;
use crate::measure::is_unmeasuring_provider;
use crate::measure::js_number;
use crate::measure::json_or_zero;
use crate::measure::num;
use crate::measure::speed_tier_sql;
use crate::sums::sums_complete;
use crate::time::MAX_SAFE_INTEGER;
use crate::time::local_midnight_ms;
use crate::time::next_midnight_ms;
use crate::time::parse_day;
use crate::uses::SessionSums;

/// A detail and its terminal summary can overlap on the SAME route; another provider/model
/// on that day is independent and must survive. Takes the day range as its two parameters.
pub const BEST_SQL: &str = "SELECT day,provider,model,MIN(rank) AS rank FROM daily
            WHERE day BETWEEN ? AND ? GROUP BY day,provider,model";

pub const FIRST_DAY: &str = "0000-01-01";
pub const LAST_DAY: &str = "9999-12-31";

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RollupQuery {
    pub from_day: String,
    pub to_day: String,
    /// A rolling millisecond window instead of whole days.
    pub from_ms: Option<i64>,
    pub to_ms: Option<i64>,
    pub hourly_day: Option<String>,
}

impl Default for RollupQuery {
    fn default() -> Self {
        RollupQuery { from_day: FIRST_DAY.to_string(), to_day: LAST_DAY.to_string(), from_ms: None, to_ms: None, hourly_day: None }
    }
}

impl RollupQuery {
    pub fn days(from_day: &str, to_day: &str) -> Self {
        RollupQuery { from_day: from_day.to_string(), to_day: to_day.to_string(), ..Self::default() }
    }
}

/// `{days, hourly?}`. Day values are the rollup JSON objects.
#[derive(Clone, Debug, PartialEq)]
pub struct Rollup {
    /// Day → rollup object, in the order the answer was assembled (a JavaScript object's order).
    pub days: Ordered<Value>,
    pub hourly: Option<Hourly>,
}

/// One retained event of the hourly view's day, as the hour buckets read it. A provider that does not measure its usage
/// reads 0 for every amount but its output, and one unmeasured turn.
#[derive(Clone, Debug, PartialEq)]
pub struct HourRow {
    pub ts: i64,
    pub provider: String,
    pub source_type: Option<String>,
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
    pub cost_usd: Option<f64>,
    pub unmeasured: bool,
}

impl HourRow {
    /// The row as the rollup document writes it.
    fn to_value(&self) -> Value {
        let mut out = Map::new();
        out.insert("ts".to_string(), Value::from(self.ts));
        out.insert("provider".to_string(), Value::from(self.provider.as_str()));
        out.insert("source_type".to_string(), self.source_type.as_deref().map_or(Value::Null, Value::from));
        out.insert("input".to_string(), js_number(self.input));
        out.insert("output".to_string(), js_number(self.output));
        out.insert("cache_read".to_string(), js_number(self.cache_read));
        out.insert("cache_write".to_string(), js_number(self.cache_write));
        out.insert("cost_usd".to_string(), self.cost_usd.map_or(Value::Null, js_number));
        out.insert("unmeasuredTurns".to_string(), js_number(if self.unmeasured { 1.0 } else { 0.0 }));
        Value::Object(out)
    }
}

/// The hourly view's records: the day's retained events, and the legacy routes no timestamp places in an hour. The
/// events are held as typed rows, not JSON objects: a busy day holds tens of thousands of them for every read of the
/// view, and only the hour buckets ever read them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hourly {
    pub rows: Vec<HourRow>,
    pub unallocated: Vec<Value>,
}

impl Hourly {
    /// `{rows, unallocated}` as the rollup document writes it.
    pub fn to_value(&self) -> Value {
        let mut out = Map::new();
        out.insert("rows".to_string(), Value::Array(self.rows.iter().map(HourRow::to_value).collect()));
        out.insert("unallocated".to_string(), Value::Array(self.unallocated.clone()));
        Value::Object(out)
    }
}

impl Rollup {
    pub fn to_value(&self) -> Value {
        let mut out = Map::new();
        out.insert("days".to_string(), Value::Object(self.days.iter().map(|(k, v)| (k.clone(), v.clone())).collect()));
        if let Some(hourly) = &self.hourly {
            out.insert("hourly".to_string(), hourly.to_value());
        }
        Value::Object(out)
    }

    /// The `{days}` document, and the hourly records as they are.
    pub fn into_parts(self) -> (Value, Option<Hourly>) {
        let mut out = Map::new();
        out.insert("days".to_string(), Value::Object(self.days.into_iter().collect()));
        (Value::Object(out), self.hourly)
    }
}

/// Calendar-day bounds, or the caller's rolling millisecond window.
fn resolve_window(query: &RollupQuery) -> Result<(i64, i64)> {
    let from = match query.from_ms {
        Some(ms) => ms,
        None if query.from_day == FIRST_DAY => 0,
        None => local_midnight_ms(parse_day(&query.from_day)?),
    };
    let to = match query.to_ms {
        Some(ms) => ms + 1,
        None if query.to_day == LAST_DAY => MAX_SAFE_INTEGER,
        None => next_midnight_ms(parse_day(&query.to_day)?),
    };
    Ok((from, to))
}

/// Stored amounts of one (day, route) from `daily`, from retained events, or from a Fast
/// route's events.
struct AmountRow {
    day: String,
    provider: String,
    model: String,
    kind: String,
    cost_source: String,
    conversation: bool,
    turns: f64,
    input: f64,
    output: f64,
    cache_read: f64,
    cache_write: f64,
    cost_usd: Option<f64>,
    duration_ms: f64,
    imported: bool,
}

impl AmountRow {
    fn amount(&self) -> Amount<'_> {
        Amount {
            provider: &self.provider,
            turns: self.turns,
            input: self.input,
            output: self.output,
            cache_read: self.cache_read,
            cache_write: self.cache_write,
            cost_usd: self.cost_usd,
            cost_source: &self.cost_source,
            duration_ms: self.duration_ms,
            unmeasured: false,
        }
    }
}

struct Route {
    bucket: Bucket,
    provider: String,
    model: String,
    kind: String,
    conversation: Bucket,
    tier: SpeedTier,
    speed: Option<(f64, f64)>,
}

impl Route {
    fn new(row: &AmountRow, tier: SpeedTier) -> Self {
        Route {
            bucket: Bucket::new(),
            provider: row.provider.clone(),
            model: row.model.clone(),
            kind: row.kind.clone(),
            conversation: Bucket::new(),
            tier,
            speed: None,
        }
    }

    fn to_value(&self) -> Value {
        let mut out = self.bucket.to_object();
        out.insert("provider".to_string(), Value::from(self.provider.as_str()));
        out.insert("model".to_string(), Value::from(self.model.as_str()));
        out.insert("kind".to_string(), Value::from(self.kind.as_str()));
        out.insert("conversation".to_string(), Value::Object(self.conversation.to_object()));
        self.tier.put_fields(&mut out);
        if let Some((output, ms)) = self.speed {
            out.insert("speedOutput".to_string(), js_number(output));
            out.insert("speedMs".to_string(), js_number(ms));
        }
        Value::Object(out)
    }
}

enum Model {
    Built(Box<Route>),
    /// A historical route restored from a legacy whole-day document.
    Raw(Value),
}

struct Day {
    bucket: Bucket,
    conversation: Bucket,
    models: Ordered<Model>,
    imported_partial: bool,
    restored: bool,
}

impl Day {
    fn new() -> Self {
        Day { bucket: Bucket::new(), conversation: Bucket::new(), models: Ordered::default(), imported_partial: false, restored: false }
    }

    fn to_value(&self) -> Value {
        let mut out = self.bucket.to_object();
        out.insert(
            "models".to_string(),
            Value::Object(
                self.models
                    .iter()
                    .map(|(key, model)| {
                        let value = match model {
                            Model::Built(route) => route.to_value(),
                            Model::Raw(value) => value.clone(),
                        };
                        (key.clone(), value)
                    })
                    .collect(),
            ),
        );
        out.insert("conversation".to_string(), Value::Object(self.conversation.to_object()));
        if self.imported_partial {
            out.insert("importedPartial".to_string(), Value::Bool(true));
        }
        if self.restored {
            out.insert("restored".to_string(), Value::Bool(true));
        }
        Value::Object(out)
    }
}

enum DayEntry {
    Built(Box<Day>),
    /// A day known only from its legacy document.
    Raw(Value),
}

type Days = Ordered<DayEntry>;

fn built<'a>(days: &'a mut Days, day: &str) -> Result<&'a mut Day> {
    match days.get_mut(day) {
        Some(DayEntry::Built(day)) => Ok(day),
        _ => Err(LedgerError::Inconsistent("a rollup row without its day")),
    }
}

fn built_route<'a>(day: &'a mut Day, key: &str) -> Result<&'a mut Route> {
    match day.models.get_mut(key) {
        Some(Model::Built(route)) => Ok(route),
        _ => Err(LedgerError::Inconsistent("a rollup row without its route")),
    }
}

fn amount_from_daily(row: &rusqlite::Row<'_>) -> rusqlite::Result<AmountRow> {
    Ok(AmountRow {
        day: row.get(0)?,
        provider: row.get(1)?,
        model: row.get(2)?,
        kind: row.get(3)?,
        cost_source: row.get(4)?,
        conversation: row.get::<_, i64>(5)? != 0,
        turns: row.get(6)?,
        input: row.get(7)?,
        output: row.get(8)?,
        cache_read: row.get(9)?,
        cache_write: row.get(10)?,
        cost_usd: row.get(11)?,
        duration_ms: row.get(12)?,
        imported: row.get::<_, i64>(13)? != 0,
    })
}

/// Event sums keyed by source type; `conversation` follows the source.
fn amount_from_events(row: &rusqlite::Row<'_>) -> rusqlite::Result<AmountRow> {
    let source_type: Option<String> = row.get(5)?;
    Ok(AmountRow {
        day: row.get(0)?,
        provider: row.get(1)?,
        model: row.get(2)?,
        kind: row.get(3)?,
        cost_source: row.get(4)?,
        conversation: is_conversation_source(source_type.as_deref()),
        turns: row.get(6)?,
        input: row.get(7)?,
        output: row.get(8)?,
        cache_read: row.get(9)?,
        cache_write: row.get(10)?,
        cost_usd: row.get(11)?,
        duration_ms: row.get(12)?,
        imported: row.get::<_, Option<i64>>(13)?.unwrap_or(0) != 0,
    })
}

/// `ts` keeps the time index for a bounded window; an unbounded one matches every row, so
/// `+ts` scans the table instead of paying one primary-key search per index entry.
fn ts_expr(alias: &str, from_ts: i64, to_ts: i64) -> String {
    if from_ts > 0 || to_ts < MAX_SAFE_INTEGER { format!("{alias}ts") } else { format!("+{alias}ts") }
}

fn read_hourly_rows(conn: &Connection, query: &RollupQuery, hourly_day: &str, from_ts: i64, to_ts: i64) -> Result<Vec<HourRow>> {
    let date = parse_day(hourly_day)?;
    let (lo, hi) =
        (if query.from_ms.is_none() { local_midnight_ms(date) } else { from_ts }, if query.to_ms.is_none() { next_midnight_ms(date) } else { to_ts });
    let mut stmt = conn.prepare(&format!(
        "SELECT e.ts,e.provider,e.source_type,e.input,e.output,e.cache_read,e.cache_write,e.cost_usd,
            COALESCE(json_extract(e.rates,'$.inputTokensKnown'),1)=0
         FROM events e JOIN ({BEST_SQL}) b USING(day,provider,model,rank)
         WHERE e.ts>=? AND e.ts<? AND e.cost_source<>'{NO_USAGE_COST_SOURCE}' ORDER BY e.ts"
    ))?;
    let rows = stmt.query_map(params![query.from_day, query.to_day, lo, hi], |row| {
        let provider: String = row.get(1)?;
        let unmeasuring = is_unmeasuring_provider(&provider);
        let number = |i: usize| -> rusqlite::Result<f64> { if unmeasuring { Ok(0.0) } else { row.get(i) } };
        let cost: Option<f64> = row.get(7)?;
        Ok(HourRow {
            ts: row.get(0)?,
            source_type: row.get(2)?,
            input: number(3)?,
            output: row.get(4)?,
            cache_read: number(5)?,
            cache_write: number(6)?,
            cost_usd: if unmeasuring { Some(0.0) } else { cost },
            unmeasured: unmeasuring || row.get(8)?,
            provider,
        })
    })?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

/// Partial calendar days must be rebuilt from retained timestamps; cached whole-day totals
/// would include usage outside a rolling window.
fn read_daily_amounts(conn: &Connection, query: &RollupQuery, from_ts: i64, to_ts: i64) -> Result<Vec<AmountRow>> {
    if query.from_ms.is_none() {
        let mut stmt = conn.prepare(&format!(
            "SELECT d.day,d.provider,d.model,d.kind,d.cost_source,d.conversation,d.turns,d.input,d.output,
                d.cache_read,d.cache_write,d.cost_usd,d.duration_ms,d.imported
             FROM daily d JOIN ({BEST_SQL}) b USING(day,provider,model,rank)"
        ))?;
        let rows = stmt.query_map(params![query.from_day, query.to_day], amount_from_daily)?;
        return Ok(rows.collect::<std::result::Result<_, _>>()?);
    }
    let mut stmt = conn.prepare(&window_amounts_sql())?;
    let rows = stmt.query_map(params![from_ts, to_ts, query.from_day, query.to_day], amount_from_events)?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

/// The sums of the events of a time window: added up per day and route, which are two integers, before a route's text is read.
/// Routes are few and events many, and events sorted by the text they share outgrow the page cache and are written to a file.
fn window_amounts_sql() -> String {
    format!(
        "WITH grouped AS (
            SELECT day,route,COUNT(*) AS turns,SUM(input) AS input,SUM(output) AS output,
                SUM(cache_read) AS cache_read,SUM(cache_write) AS cache_write,
                SUM(cost_usd) AS cost_usd,SUM(duration_ms) AS duration_ms
            FROM usage_events WHERE ts>=? AND ts<? GROUP BY day,route
        ), attributed AS (
            SELECT {day} AS day,
                json_extract(r.signature,'$[0]') AS provider,
                json_extract(r.signature,'$[1]') AS model,
                json_extract(r.signature,'$[2]') AS kind,
                json_extract(r.signature,'$[3]') AS source_type,
                json_extract(r.signature,'$[4]') AS cost_source,
                json_extract(r.signature,'$[6]') AS origin,
                json_extract(r.signature,'$[7]') AS rank,
                e.turns,e.input,e.output,e.cache_read,e.cache_write,e.cost_usd,e.duration_ms
            FROM grouped e JOIN usage_routes r ON r.id=e.route
            WHERE json_extract(r.signature,'$[4]')<>'{NO_USAGE_COST_SOURCE}'
        )
        SELECT e.day,e.provider,e.model,e.kind,e.cost_source,e.source_type,
            SUM(e.turns),SUM(e.input),SUM(e.output),SUM(e.cache_read),SUM(e.cache_write),
            SUM(e.cost_usd),SUM(e.duration_ms),MAX(e.origin!='live')
        FROM attributed e JOIN ({BEST_SQL}) b USING(day,provider,model,rank)
        GROUP BY e.day,e.rank,e.provider,e.model,e.kind,e.cost_source,e.source_type",
        day = day_text_sql("e"),
    )
}

fn fold_daily_amounts(days: &mut Days, amounts: &[AmountRow]) -> Result<()> {
    for row in amounts {
        let entry = days.entry(&row.day, || DayEntry::Built(Box::new(Day::new())));
        let DayEntry::Built(day) = entry else {
            return Err(LedgerError::Inconsistent("a rollup day built twice"));
        };
        let route = match day
            .models
            .entry(&SpeedTier::Standard.route_key(&row.provider, &row.model), || Model::Built(Box::new(Route::new(row, SpeedTier::Standard))))
        {
            Model::Built(route) => route,
            Model::Raw(_) => {
                return Err(LedgerError::Inconsistent("a raw route before the legacy merge"));
            }
        };
        let amount = row.amount();
        day.bucket.add(&amount, 1.0);
        route.bucket.add(&amount, 1.0);
        if row.conversation {
            day.conversation.add(&amount, 1.0);
            route.conversation.add(&amount, 1.0);
        }
        if row.imported {
            day.imported_partial = true;
        }
    }
    Ok(())
}

/// Premium-speed calls (the tier is on the route signature, not in the daily totals) read from
/// the retained originals, to become a route of their own.
fn read_premium_amounts(conn: &Connection, query: &RollupQuery, from_ts: i64, to_ts: i64) -> Result<Vec<(AmountRow, SpeedTier)>> {
    let ts = ts_expr("e.", from_ts, to_ts);
    // Routes are few and events many: a ledger with no premium route
    // skips the event scan, and the tier is read once per route, not per event.
    let premium_routes = format!(
        "SELECT * FROM (
          SELECT r.id,
            json_extract(r.signature,'$[0]') AS provider,
            json_extract(r.signature,'$[1]') AS model,
            json_extract(r.signature,'$[2]') AS kind,
            json_extract(r.signature,'$[3]') AS source_type,
            json_extract(r.signature,'$[4]') AS cost_source,
            json_extract(r.signature,'$[7]') AS rank,
            {tier} AS speed_tier
          FROM usage_routes r
          WHERE json_extract(r.signature,'$[4]')<>'{NO_USAGE_COST_SOURCE}'
        ) WHERE speed_tier<>'standard'",
        tier = speed_tier_sql("r.signature")
    );
    let any: Option<i64> = conn.prepare(&format!("{premium_routes} LIMIT 1"))?.query_row([], |r| r.get(0)).map(Some).or_else(|e| match e {
        rusqlite::Error::QueryReturnedNoRows => Ok(None),
        e => Err(e),
    })?;
    if any.is_none() {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare(&format!(
        "WITH premium_routes AS MATERIALIZED ({premium_routes}), premium AS (
            SELECT {day} AS day,
                r.provider,r.model,r.kind,r.source_type,r.cost_source,r.rank,r.speed_tier,
                e.input,e.output,e.cache_read,e.cache_write,e.cost_usd,e.duration_ms
            FROM usage_events e JOIN premium_routes r ON r.id=e.route
            WHERE {ts}>=? AND {ts}<?
        )
        SELECT f.day,f.provider,f.model,f.kind,f.cost_source,f.source_type,
            COUNT(*),SUM(f.input),SUM(f.output),SUM(f.cache_read),SUM(f.cache_write),
            SUM(f.cost_usd),SUM(f.duration_ms),0,f.speed_tier
        FROM premium f JOIN ({BEST_SQL}) b USING(day,provider,model,rank)
        GROUP BY f.day,f.rank,f.provider,f.model,f.kind,f.cost_source,f.source_type,f.speed_tier",
        day = day_text_sql("e"),
    ))?;
    let rows = stmt.query_map(params![from_ts, to_ts, query.from_day, query.to_day], |row| Ok((amount_from_events(row)?, row.get(14)?)))?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

fn fold_premium_amounts(days: &mut Days, rows: &[(AmountRow, SpeedTier)]) -> Result<()> {
    for (row, tier) in rows {
        let Some(DayEntry::Built(day)) = days.get_mut(&row.day) else {
            continue;
        };
        let normal_key = SpeedTier::Standard.route_key(&row.provider, &row.model);
        if !matches!(day.models.get(&normal_key), Some(Model::Built(_))) {
            continue;
        }
        let key = tier.route_key(&row.provider, &row.model);
        day.models.entry(&key, || Model::Built(Box::new(Route::new(row, *tier))));
        let amount = row.amount();
        for (target_key, sign) in [(key, 1.0), (normal_key, -1.0)] {
            let route = built_route(day, &target_key)?;
            route.bucket.add(&amount, sign);
            if row.conversation {
                route.conversation.add(&amount, sign);
            }
        }
    }
    // A model with no Standard calls keeps only its evidenced premium rows.
    for entry in days.values_mut() {
        let DayEntry::Built(day) = entry else {
            continue;
        };
        let dropped: Vec<String> = day
            .models
            .iter()
            .filter(|(key, model)| {
                matches!(model, Model::Built(route) if route.tier == SpeedTier::Standard && route.bucket.turns <= 0.0)
                    && [SpeedTier::Fast, SpeedTier::Ultrafast].into_iter().any(|tier| day.models.contains_key(&tier.key(key)))
            })
            .map(|(key, _)| key.clone())
            .collect();
        for key in dropped {
            day.models.remove(&key);
        }
    }
    Ok(())
}

/// The requests of one (day, route) whose provider reported no input. `daily` has no column for them.
pub(crate) struct UnknownInputRow {
    day: String,
    provider: String,
    model: String,
    source_type: Option<String>,
    tier: SpeedTier,
    turns: f64,
}

/// Whole days are counted from the sessions' sums, one row of a session, day and route for its requests; a window, and a
/// ledger whose sums are still being built, from the requests themselves.
pub(crate) fn read_unknown_input(conn: &Connection, query: &RollupQuery) -> Result<Vec<UnknownInputRow>> {
    let (from_ts, to_ts) = resolve_window(query)?;
    let window = [from_ts, to_ts];
    let (counted, bounds): (_, &[i64]) = if query.from_ms.is_none() && query.to_ms.is_none() && sums_complete(conn)? {
        let sums = "SELECT e.day,e.route,SUM(e.turns) AS turns FROM usage_session_days e
            WHERE e.route IN (SELECT id FROM unknown_routes) GROUP BY e.day,e.route";
        (sums, &[])
    } else {
        let requests = "SELECT e.day,e.route,COUNT(*) AS turns FROM unknown_routes u CROSS JOIN usage_events e ON e.route=u.id
            WHERE e.ts>=? AND e.ts<? GROUP BY e.day,e.route";
        (requests, &window)
    };
    let mut stmt = conn.prepare(&format!(
        "WITH unknown_routes AS MATERIALIZED (
            SELECT r.id,
                json_extract(r.signature,'$[0]') AS provider,
                json_extract(r.signature,'$[1]') AS model,
                json_extract(r.signature,'$[3]') AS source_type,
                json_extract(r.signature,'$[7]') AS rank,
                {tier} AS speed_tier
            FROM usage_routes r
            WHERE {unknown} AND json_extract(r.signature,'$[4]')<>'{NO_USAGE_COST_SOURCE}'
        ), counted AS ({counted}), attributed AS (
            SELECT {day} AS day,u.provider,u.model,u.source_type,u.rank,u.speed_tier,c.turns
            FROM counted c JOIN unknown_routes u ON u.id=c.route
        )
        SELECT a.day,a.provider,a.model,a.source_type,a.speed_tier,a.turns
        FROM attributed a JOIN ({BEST_SQL}) b USING(day,provider,model,rank)",
        tier = speed_tier_sql("r.signature"),
        unknown = input_unknown_sql("r.signature"),
        day = day_text_sql("c"),
    ))?;
    let mut values: Vec<&dyn rusqlite::ToSql> = bounds.iter().map(|bound| bound as &dyn rusqlite::ToSql).collect();
    values.extend([&query.from_day as &dyn rusqlite::ToSql, &query.to_day]);
    let rows = stmt.query_map(&values[..], |row| {
        Ok(UnknownInputRow { day: row.get(0)?, provider: row.get(1)?, model: row.get(2)?, source_type: row.get(3)?, tier: row.get(4)?, turns: row.get(5)? })
    })?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

/// Counts them on their day, their route and either's conversation share.
pub(crate) fn fold_unknown_input(days: &mut Ordered<Value>, rows: &[UnknownInputRow]) {
    fn count(bucket: Option<&mut Value>, turns: f64) {
        if let Some(bucket) = bucket.filter(|bucket| bucket.is_object()) {
            bucket["unmeasuredTurns"] = js_number(num(field(bucket, "unmeasuredTurns")) + turns);
        }
    }
    // [`Bucket::add`] already counts every request of an unmeasuring provider.
    for row in rows.iter().filter(|row| !is_unmeasuring_provider(&row.provider)) {
        let Some(day) = days.get_mut(&row.day) else { continue };
        let conversation = is_conversation_source(row.source_type.as_deref());
        let route = row.tier.route_key(&row.provider, &row.model);
        count(Some(&mut *day), row.turns);
        count(day.get_mut("models").and_then(|models| models.get_mut(&route)), row.turns);
        if conversation {
            count(day.get_mut("conversation"), row.turns);
            count(day.get_mut("models").and_then(|models| models.get_mut(&route)).and_then(|route| route.get_mut("conversation")), row.turns);
        }
    }
}

struct SessionRow {
    day: String,
    provider: String,
    model: String,
    source_type: Option<String>,
    origin: String,
    tier: SpeedTier,
    session_id: String,
    sums: SessionSums,
}

/// `day_sessions` cannot attribute an id to a route. Use the retained originals, without
/// modifying them or guessing from account/pool ids. Compact integer keys are aggregated
/// BEFORE the attribution is decoded.
fn read_session_attribution(conn: &Connection, query: &RollupQuery, from_ts: i64, to_ts: i64) -> Result<Vec<SessionRow>> {
    let ts = ts_expr("", from_ts, to_ts);
    let mut stmt = conn.prepare(&format!(
        "WITH grouped AS (
            SELECT day,route,session,COUNT(*) AS turns,SUM(input) AS input,SUM(output) AS output,
                SUM(cache_read) AS cacheRead,SUM(cache_write) AS cacheWrite,SUM(COALESCE(cost_usd,0)) AS costUsd,
                SUM(CASE WHEN duration_ms>0 AND output>0 THEN output ELSE 0 END) AS speedOutput,
                SUM(CASE WHEN duration_ms>0 AND output>0 THEN duration_ms ELSE 0 END) AS speedMs
            FROM usage_events WHERE {ts}>=? AND {ts}<?
            GROUP BY day,route,session
        ), attributed AS (
            SELECT {day} AS day,
                json_extract(r.signature,'$[0]') AS provider,
                json_extract(r.signature,'$[1]') AS model,
                json_extract(r.signature,'$[3]') AS source_type,
                json_extract(r.signature,'$[6]') AS origin,
                json_extract(r.signature,'$[7]') AS rank,
                {tier} AS speed_tier,
                s.value AS session_id,
                e.session,e.route,e.turns,e.input,e.output,e.cacheRead,e.cacheWrite,e.costUsd,e.speedOutput,e.speedMs
            FROM grouped e JOIN usage_routes r ON r.id=e.route
            JOIN usage_sessions s ON s.id=e.session
            WHERE json_extract(r.signature,'$[4]')<>'{NO_USAGE_COST_SOURCE}'
        )
        SELECT e.day,e.provider,e.model,e.source_type,e.origin,e.speed_tier,e.session_id,
            e.session,e.route,e.turns,e.input,e.output,e.cacheRead,e.cacheWrite,e.costUsd,e.speedOutput,e.speedMs
        FROM attributed e JOIN ({BEST_SQL}) b USING(day,provider,model,rank)",
        day = day_text_sql("e"),
        tier = speed_tier_sql("r.signature"),
    ))?;
    let rows = stmt.query_map(params![from_ts, to_ts, query.from_day, query.to_day], |row| {
        Ok(SessionRow {
            day: row.get(0)?,
            provider: row.get(1)?,
            model: row.get(2)?,
            source_type: row.get(3)?,
            origin: row.get(4)?,
            tier: row.get(5)?,
            session_id: row.get(6)?,
            sums: SessionSums {
                session: row.get(7)?,
                route: row.get(8)?,
                turns: row.get(9)?,
                input: row.get(10)?,
                output: row.get(11)?,
                cache_read: row.get(12)?,
                cache_write: row.get(13)?,
                cost_usd: row.get(14)?,
                speed_output: row.get(15)?,
                speed_ms: row.get(16)?,
            },
        })
    })?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

fn fold_session_attribution(days: &mut Days, rows: &[SessionRow]) -> Result<()> {
    for row in rows {
        let classified = row.origin != "trace" || row.source_type.as_deref().is_some_and(|s| !s.is_empty());
        if classified && !is_conversation_source(row.source_type.as_deref()) {
            continue;
        }
        let day = built(days, &row.day)?;
        let key = row.tier.route_key(&row.provider, &row.model);
        let named = classified && !row.session_id.is_empty() && !["no-session", "(none)"].contains(&row.session_id.as_str());
        let sums = &row.sums;
        let tokens = if is_unmeasuring_provider(&row.provider) { sums.output } else { sums.input + sums.output + sums.cache_read + sums.cache_write };
        let route = built_route(day, &key)?;
        for target in [&mut route.bucket, &mut route.conversation] {
            attribute(target, &row.session_id, named, tokens);
        }
        for target in [&mut day.bucket, &mut day.conversation] {
            attribute(target, &row.session_id, named, tokens);
        }
    }
    Ok(())
}

fn attribute(target: &mut Bucket, session_id: &str, named: bool, tokens: f64) {
    if named {
        *target.sessions.entry(session_id, || 0.0) += tokens;
    } else {
        target.sessions_complete = false;
    }
}

/// Output speed: output tokens over the wall time of the requests that produced them. Only
/// timed requests with output count, so untimed output never dilutes a route's figure.
fn read_output_speed(conn: &Connection, query: &RollupQuery, from_ts: i64, to_ts: i64) -> Result<Vec<SpeedRow>> {
    let ts = ts_expr("", from_ts, to_ts);
    let mut stmt = conn.prepare(&format!(
        "WITH timed AS (
            SELECT day,route,SUM(output) AS output,SUM(duration_ms) AS duration_ms
            FROM usage_events WHERE {ts}>=? AND {ts}<? AND duration_ms>0 AND output>0
            GROUP BY day,route
        ), attributed AS (
            SELECT {day} AS day,
                json_extract(r.signature,'$[0]') AS provider,
                json_extract(r.signature,'$[1]') AS model,
                json_extract(r.signature,'$[7]') AS rank,
                {tier} AS speed_tier,
                t.output,t.duration_ms
            FROM timed t JOIN usage_routes r ON r.id=t.route
        )
        SELECT a.day,a.provider,a.model,a.speed_tier,a.output,a.duration_ms
        FROM attributed a JOIN ({BEST_SQL}) b USING(day,provider,model,rank)",
        day = day_text_sql("t"),
        tier = speed_tier_sql("r.signature"),
    ))?;
    let rows = stmt.query_map(params![from_ts, to_ts, query.from_day, query.to_day], |row| {
        Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?))
    })?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

/// `(day, provider, model, tier, output tokens, wall ms)` of the timed requests of one route.
type SpeedRow = (String, String, String, SpeedTier, f64, f64);

fn fold_output_speed(days: &mut Days, rows: &[SpeedRow]) {
    for (day, provider, model, tier, output, ms) in rows {
        let Some(DayEntry::Built(day)) = days.get_mut(day) else {
            continue;
        };
        if let Some(Model::Built(route)) = day.models.get_mut(&tier.route_key(provider, model)) {
            let (o, m) = route.speed.unwrap_or((0.0, 0.0));
            route.speed = Some((o + output, m + ms));
        }
    }
}

fn field(value: &Value, name: &str) -> f64 {
    json_or_zero(value.get(name))
}

/// The same measurement rule as [`Bucket::add`] for a legacy document: Cursor's routes were
/// never measured spend.
fn unmeasure(provider: &str, source: &Value) -> Value {
    if !is_unmeasuring_provider(provider) {
        return source.clone();
    }
    let mut out = source.as_object().cloned().unwrap_or_default();
    for name in ["input", "cacheRead", "cacheWrite", "costUsd", "costBilled", "costEstimated", "costKnownTurns"] {
        out.insert(name.to_string(), js_number(0.0));
    }
    out.insert("unmeasuredTurns".to_string(), js_number(field(source, "turns")));
    Value::Object(out)
}

/// `normalizeLegacyUsageDay`: a stored whole-day document with its Cursor routes taken
/// back out of the day totals.
fn normalize_legacy_day(mut day: Value) -> Value {
    let Some(models) = day.get("models").and_then(Value::as_object).cloned() else {
        return day;
    };
    for (key, route) in models {
        let provider = match route.get("provider").and_then(Value::as_str).filter(|p| !p.is_empty()) {
            Some(provider) => provider.to_string(),
            None => match key.find('/') {
                Some(i) => key[..i].to_string(),
                None => key.chars().take(key.chars().count().saturating_sub(1)).collect(),
            },
        };
        if !is_unmeasuring_provider(&provider) {
            continue;
        }
        for (target_at, source) in [(None, Some(&route)), (Some("conversation"), route.get("conversation"))] {
            let target = match target_at {
                None => Some(&mut day),
                Some(name) => day.get_mut(name),
            };
            let (Some(target), Some(source)) = (target, source) else {
                continue;
            };
            let (Some(target), true) = (target.as_object_mut(), source.is_object()) else {
                continue;
            };
            for name in ["input", "cacheRead", "cacheWrite", "costUsd", "costBilled", "costEstimated", "costKnownTurns"] {
                let left = json_or_zero(target.get(name)) - field(source, name);
                target.insert(name.to_string(), js_number(left.max(0.0)));
            }
            let added = json_or_zero(target.get("unmeasuredTurns")) + field(source, "turns");
            target.insert("unmeasuredTurns".to_string(), js_number(added));
        }
        let mut measured = unmeasure(&provider, &route);
        if let Some(conversation) = route.get("conversation").filter(|c| !c.is_null()) {
            measured["conversation"] = unmeasure(&provider, conversation);
        }
        day["models"][&key] = measured;
    }
    day
}

fn merge_legacy_bucket(target: &mut Bucket, source: &Value, kind: &str) {
    target.turns += num(field(source, "turns"));
    target.input += num(field(source, "input"));
    target.output += num(field(source, "output"));
    target.cache_read += num(field(source, "cacheRead"));
    target.cache_write += num(field(source, "cacheWrite"));
    target.cost_usd += num(field(source, "costUsd"));
    target.duration_ms += num(field(source, "durationMs"));
    target.duration_turns += num(field(source, "durationTurns"));
    target.unmeasured_turns += num(field(source, "unmeasuredTurns"));
    if source.get("costKnownTurns").is_some_and(|v| !v.is_null()) {
        target.cost_known_turns += num(field(source, "costKnownTurns"));
    } else if num(field(source, "costUsd")) > 0.0 || kind == "local" {
        target.cost_known_turns += num(field(source, "turns"));
    }
    target.cost_billed += num(field(source, "costBilled"));
    let estimated = match source.get("costEstimated") {
        Some(v) if !v.is_null() => field(source, "costEstimated"),
        _ => field(source, "costUsd"),
    };
    target.cost_estimated += num(estimated);
    target.sessions_complete = false;
}

fn merge_legacy_days(conn: &Connection, days: &mut Days, hourly: &mut Option<Hourly>, query: &RollupQuery) -> Result<()> {
    let mut stmt = conn.prepare("SELECT day, document FROM legacy_days WHERE day BETWEEN ?1 AND ?2")?;
    let documents: Vec<(String, String)> =
        stmt.query_map(params![query.from_day, query.to_day], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<std::result::Result<_, _>>()?;
    let mut unallocated: Vec<Value> = Vec::new();
    for (name, document) in documents {
        let legacy = normalize_legacy_day(serde_json::from_str(&document)?);
        let is_hourly = query.hourly_day.as_deref() == Some(name.as_str());
        let legacy_models: Vec<(String, Value)> =
            legacy.get("models").and_then(Value::as_object).map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default();
        let Some(entry) = days.get_mut(&name) else {
            let mut raw = legacy;
            raw["importedPartial"] = Value::Bool(true);
            days.insert(name, DayEntry::Raw(raw));
            if is_hourly {
                unallocated.extend(legacy_models.into_iter().map(|(_, route)| route));
            }
            continue;
        };
        let DayEntry::Built(day) = entry else {
            continue;
        };
        for (key, route) in legacy_models {
            let (base, tier) = SpeedTier::split_key(&key);
            // A legacy Fast key could cover either premium tier; don't add its aggregate
            // back in when the retained requests split out only an Ultra Fast row.
            if day.models.contains_key(&key) || (tier == SpeedTier::Fast && day.models.contains_key(&SpeedTier::Ultrafast.key(base))) {
                continue;
            }
            // A disjoint historical route is preserved, not an inferred balance of an
            // overlapping one; its session count stays unknown.
            let mut kept = route.clone();
            kept["sessionsComplete"] = Value::Bool(false);
            day.models.insert(key, Model::Raw(kept));
            if is_hourly {
                unallocated.push(route.clone());
            }
            let kind = route.get("kind").and_then(Value::as_str).unwrap_or("");
            merge_legacy_bucket(&mut day.bucket, &route, kind);
            if let Some(conversation) = route.get("conversation").filter(|c| !c.is_null()) {
                merge_legacy_bucket(&mut day.conversation, conversation, kind);
            }
            day.imported_partial = true;
            if legacy.get("restored").is_some_and(|v| !v.is_null() && v != &Value::Bool(false)) {
                day.restored = true;
            }
        }
    }
    if let Some(hourly) = hourly {
        hourly.unallocated.extend(unallocated);
    }
    Ok(())
}

/// The rollup of a range, its requests of unknown input counted.
pub(crate) fn rollup_usage(conn: &Connection, query: &RollupQuery) -> Result<Rollup> {
    Ok(rollup_with_sessions(conn, query)?.0)
}

/// [`rollup_usage`] with the sums of its sessions, which it reads anyway.
pub(crate) fn rollup_with_sessions(conn: &Connection, query: &RollupQuery) -> Result<(Rollup, Vec<SessionSums>)> {
    let (mut rollup, sessions) = amounts_with_sessions(conn, query)?;
    fold_unknown_input(&mut rollup.days, &read_unknown_input(conn, query)?);
    Ok((rollup, sessions))
}

/// Reads cached amounts; groups retained attribution separately for distinct sessions.
pub(crate) fn rollup_amounts(conn: &Connection, query: &RollupQuery) -> Result<Rollup> {
    Ok(amounts_with_sessions(conn, query)?.0)
}

fn amounts_with_sessions(conn: &Connection, query: &RollupQuery) -> Result<(Rollup, Vec<SessionSums>)> {
    let (from_ts, to_ts) = resolve_window(query)?;
    let mut days = Days::default();
    let mut hourly = match &query.hourly_day {
        Some(hourly_day) => Some(Hourly { rows: read_hourly_rows(conn, query, hourly_day, from_ts, to_ts)?, unallocated: Vec::new() }),
        None => None,
    };
    fold_daily_amounts(&mut days, &read_daily_amounts(conn, query, from_ts, to_ts)?)?;
    fold_premium_amounts(&mut days, &read_premium_amounts(conn, query, from_ts, to_ts)?)?;
    fold_output_speed(&mut days, &read_output_speed(conn, query, from_ts, to_ts)?);
    let sessions = read_session_attribution(conn, query, from_ts, to_ts)?;
    fold_session_attribution(&mut days, &sessions)?;
    // Timeless legacy totals cannot establish membership in a rolling window; they remain
    // available in the calendar and history views.
    if query.from_ms.is_none() {
        merge_legacy_days(conn, &mut days, &mut hourly, query)?;
    }
    let days = days
        .into_iter()
        .map(|(name, entry)| {
            let value = match entry {
                DayEntry::Built(day) => day.to_value(),
                DayEntry::Raw(value) => value,
            };
            (name, value)
        })
        .collect();
    Ok((Rollup { days, hourly }, sessions.into_iter().map(|row| row.sums).collect()))
}

#[cfg(test)]
mod tests {
    use rusqlite::StatementStatus;
    use serde_json::json;

    use super::*;
    use crate::append::UsageRecord;
    use crate::append::append_batch;
    use crate::schema::prepare;
    use crate::time::day_key;

    const START: i64 = 1_795_500_000_000;

    /// A ledger of `events` requests, one a second, over two routes that read the same but for their rates.
    fn ledger(events: i64) -> Connection {
        let mut conn = Connection::open_in_memory().unwrap();
        prepare(&mut conn).unwrap();
        let rows: Vec<UsageRecord> = (0..events)
            .map(|n| {
                let ts = START + n * 1_000;
                serde_json::from_value(json!({
                    "id": format!("r{n}"), "ts": ts, "day": day_key(ts), "provider": "p", "model": "m", "kind": "api",
                    "sessionId": "s1", "sourceType": "lead", "input": 10, "output": 5, "cacheRead": 1, "cacheWrite": 2,
                    "costUsd": 0.5, "costSource": "catalog", "rates": format!("{{\"input\":{}}}", n % 2), "origin": "live", "durationMs": 100
                }))
                .unwrap()
            })
            .collect();
        assert_eq!(append_batch(&mut conn, &rows).unwrap(), rows.len());
        assert_eq!(conn.query_row("SELECT COUNT(*) FROM usage_routes", [], |row| row.get::<_, i64>(0)).unwrap(), 2);
        conn
    }

    /// The steps SQLite takes to answer `sql` over the whole of `conn`'s events.
    fn steps(conn: &Connection, sql: &str) -> i32 {
        let mut stmt = conn.prepare(sql).unwrap();
        let params: &[&dyn rusqlite::ToSql] = &[&0_i64, &i64::MAX, &FIRST_DAY, &LAST_DAY];
        let mut rows = stmt.query(&params[..stmt.parameter_count()]).unwrap();
        while rows.next().unwrap().is_some() {}
        drop(rows);
        stmt.get_status(StatementStatus::VmStep)
    }

    /// One request more costs a window's sums what adding it to its route costs, and no reading of the route's text.
    #[test]
    fn a_request_more_in_a_window_costs_its_sums_no_reading_of_its_route() {
        const MORE: i32 = 1_000;
        const ADDED_UP: &str = "SELECT day,route,COUNT(*),SUM(input),SUM(output),SUM(cache_read),SUM(cache_write),SUM(cost_usd),SUM(duration_ms)
            FROM usage_events WHERE ts>=? AND ts<? GROUP BY day,route";
        let (few, many) = (ledger(100), ledger(100 + i64::from(MORE)));
        let more = |sql: &str| steps(&many, sql) - steps(&few, sql);

        let (sums, added_up) = (more(&window_amounts_sql()), more(ADDED_UP));

        assert!(added_up > MORE, "each request is read: {added_up} steps");
        assert!(sums < added_up + MORE, "{sums} steps for {MORE} requests more, {added_up} to add them up");
    }

    /// Requests of two routes that read the same are one amount of the window, and those outside the window are none.
    #[test]
    fn a_windows_amounts_are_those_of_its_requests_whatever_route_they_took() {
        let conn = ledger(10);
        let (from, to) = (START + 2_000, START + 9_000);
        let query = RollupQuery { from_ms: Some(from), to_ms: Some(to), ..RollupQuery::default() };

        let amounts = read_daily_amounts(&conn, &query, from, to).unwrap();

        let [row] = &amounts[..] else { panic!("one amount, not {}", amounts.len()) };
        assert_eq!((row.day.as_str(), row.provider.as_str(), row.model.as_str(), row.kind.as_str()), (day_key(from).as_str(), "p", "m", "api"));
        assert_eq!((row.cost_source.as_str(), row.conversation, row.imported), ("catalog", true, false));
        assert_eq!([row.turns, row.input, row.output, row.cache_read, row.cache_write, row.duration_ms], [7.0, 70.0, 35.0, 7.0, 14.0, 700.0]);
        assert_eq!(row.cost_usd, Some(3.5));
    }
}
