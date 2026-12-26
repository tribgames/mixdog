//! What a period's requests were for: the user's conversations, the agents they ran, or anything else; and what each
//! conversation came to with its agents. Whole days are read from the sessions' day sums, a window from its requests.

use std::collections::HashMap;
use std::collections::HashSet;

use crate::bucket::Amount;
use crate::bucket::Bucket;
use crate::db::Connection;
use crate::db::params;
use crate::error::Result;
use crate::measure::NO_USAGE_COST_SOURCE;
use crate::measure::input_unknown_sql;
use crate::rollup::BEST_SQL;
use crate::rollup::RollupQuery;
use crate::sums::sums_complete;
use crate::time::day_number;

/// A hosted search's session is the asking session's id, this, and a random part.
const SEARCH_ID: &str = ":native-web-search:";

/// The sums of one session's requests over one route.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct SessionSums {
    pub session: i64,
    pub route: i64,
    pub turns: f64,
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
    pub cost_usd: f64,
    pub speed_output: f64,
    pub speed_ms: f64,
}

/// What a route's requests are for, by the source they name.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Purpose {
    /// The conversation's own, unless its session is an agent's (it names an owner).
    Conversation,
    Agent,
    /// Work done for the session it names, or for that session's owner.
    Errand,
    /// Work no conversation asked for.
    Background,
    /// Requests of a release that recorded no source: a conversation can have sent them.
    Unnamed,
}

impl Purpose {
    /// Whether the requests can be a conversation's or an agent's.
    fn is_attributed(self) -> bool {
        !matches!(self, Purpose::Background | Purpose::Unnamed)
    }
}

fn purpose_of(source: &str) -> Purpose {
    match mixdog_js::js_trim(source).to_lowercase().as_str() {
        "cli" | "agent" | "explore" => Purpose::Agent,
        "native-web-search" | "cache-warm" | "compaction" => Purpose::Errand,
        "" => Purpose::Unnamed,
        "memory-cycle" | "schedule" | "webhook" | "session-title" | "effort-judge" | "exec" | "heartbeat" => Purpose::Background,
        _ => Purpose::Conversation,
    }
}

struct Route {
    provider: String,
    model: String,
    rank: i64,
    cost_source: String,
    unmeasured: bool,
    purpose: Purpose,
}

#[derive(Default)]
pub(crate) struct Spent {
    pub bucket: Bucket,
    pub speed_output: f64,
    pub speed_ms: f64,
}

impl Spent {
    fn add(&mut self, sums: &SessionSums, route: &Route) {
        self.bucket.add(
            &Amount {
                provider: &route.provider,
                turns: sums.turns,
                input: sums.input,
                output: sums.output,
                cache_read: sums.cache_read,
                cache_write: sums.cache_write,
                cost_usd: Some(sums.cost_usd),
                cost_source: &route.cost_source,
                duration_ms: 0.0,
                unmeasured: route.unmeasured,
            },
            1.0,
        );
        self.speed_output += sums.speed_output;
        self.speed_ms += sums.speed_ms;
    }
}

/// What the conversations and the agents spent in a period (the rest of its totals is everything else's), and each
/// conversation's spend with its agents', by session id.
#[derive(Default)]
pub(crate) struct Uses {
    pub conversation: Spent,
    pub agent: Spent,
    pub conversations: Vec<(String, Spent)>,
}

impl Uses {
    /// `window` holds the sums of a query over a time window. Of whole days there are none while the day sums are built.
    pub(crate) fn read(conn: &Connection, query: &RollupQuery, window: Option<Vec<SessionSums>>) -> Result<Option<Self>> {
        let routes = read_routes(conn)?;
        match window {
            Some(sums) => Ok(Some(Self::of(conn, &routes, &sums)?)),
            None if sums_complete(conn)? => Ok(Some(Self::of(conn, &routes, &read_day_sums(conn, query, &routes)?)?)),
            None => Ok(None),
        }
    }

    fn of(conn: &Connection, routes: &HashMap<i64, Route>, sums: &[SessionSums]) -> Result<Self> {
        let used = || sums.iter().filter_map(|row| routes.get(&row.route).filter(|route| route.purpose.is_attributed()).map(|route| (row, route)));
        let sessions: HashSet<i64> = used().map(|(row, _)| row.session).collect();
        let errands: HashSet<i64> = used().filter(|(_, route)| route.purpose == Purpose::Errand).map(|(row, _)| row.session).collect();
        let callers = Callers::read(conn, sessions, &errands)?;
        let mut out = Self::default();
        let mut by_root: HashMap<Root, Spent> = HashMap::new();
        for (row, route) in used() {
            let called = callers.owners.contains_key(&row.session);
            let agent = match route.purpose {
                Purpose::Agent => true,
                Purpose::Conversation => called,
                Purpose::Errand | Purpose::Background | Purpose::Unnamed => false,
            };
            if agent {
                out.agent.add(row, route);
            } else if route.purpose == Purpose::Conversation {
                out.conversation.add(row, route);
            }
            if callers.nameless.contains(&row.session) || (route.purpose == Purpose::Agent && !called) {
                continue;
            }
            by_root.entry(callers.root(row.session)).or_default().add(row, route);
        }
        out.conversations = named(conn, routes, by_root)?;
        Ok(out)
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum Root {
    Session(i64),
    /// A session the ledger holds no request of.
    Named(String),
}

/// Which session called which.
struct Callers {
    owners: HashMap<i64, Root>,
    /// The entries of requests that named no session: whoever sent them, they share one.
    nameless: HashSet<i64>,
}

impl Callers {
    fn read(conn: &Connection, sessions: HashSet<i64>, errands: &HashSet<i64>) -> Result<Self> {
        let nameless: HashSet<i64> = conn
            .prepare("SELECT id FROM usage_sessions WHERE value IN ('','no-session','(none)')")?
            .query_map([], |row| row.get(0))?
            .collect::<std::result::Result<_, _>>()?;
        let mut owners: HashMap<i64, Root> = HashMap::new();
        let mut owner_of = conn.prepare("SELECT o.session,o.owner FROM json_each(?1) asked CROSS JOIN usage_session_owners o ON o.session=asked.value")?;
        let mut asker_of = conn.prepare(
            "SELECT e.id,e.asker,s.id FROM (
                SELECT s.id,substr(s.value,1,instr(s.value,?2)-1) AS asker
                FROM json_each(?1) asked CROSS JOIN usage_sessions s ON s.id=asked.value WHERE instr(s.value,?2)>1
             ) e LEFT JOIN usage_sessions s ON s.value=e.asker",
        )?;
        let mut seen = nameless.clone();
        let mut asked: Vec<i64> = sessions.into_iter().filter(|id| seen.insert(*id)).collect();
        while !asked.is_empty() {
            let mut found: HashMap<i64, Root> = owner_of
                .query_map([serde_json::to_string(&asked)?], |row| Ok((row.get(0)?, Root::Session(row.get(1)?))))?
                .collect::<std::result::Result<_, _>>()?;
            // Searches recorded before they named their owner still carry the asking session in their own id.
            let unowned: Vec<i64> = asked.iter().filter(|id| errands.contains(id) && !found.contains_key(id)).copied().collect();
            if !unowned.is_empty() {
                let askers = asker_of.query_map(params![serde_json::to_string(&unowned)?, SEARCH_ID], |row| {
                    let known: Option<i64> = row.get(2)?;
                    Ok((row.get::<_, i64>(0)?, known.map_or(Root::Named(row.get(1)?), Root::Session)))
                })?;
                for asker in askers {
                    let (session, asker) = asker?;
                    found.insert(session, asker);
                }
            }
            asked = found
                .values()
                .filter_map(|owner| match owner {
                    Root::Session(id) if seen.insert(*id) => Some(*id),
                    _ => None,
                })
                .collect();
            owners.extend(found);
        }
        Ok(Self { owners, nameless })
    }

    /// The session at the head of the calls that led to `session`.
    fn root(&self, session: i64) -> Root {
        let mut passed = HashSet::from([session]);
        let mut at = session;
        while let Some(owner) = self.owners.get(&at) {
            match owner {
                Root::Session(id) if passed.insert(*id) => at = *id,
                Root::Session(_) => break,
                Root::Named(_) => return owner.clone(),
            }
        }
        Root::Session(at)
    }
}

/// The roots by session id, the largest cost first. A session that never talked but ran as an agent
/// (its caller was not recorded) or as background work is no conversation.
fn named(conn: &Connection, routes: &HashMap<i64, Route>, by_root: HashMap<Root, Spent>) -> Result<Vec<(String, Spent)>> {
    let known: Vec<i64> = by_root
        .keys()
        .filter_map(|root| match root {
            Root::Session(id) => Some(*id),
            Root::Named(_) => None,
        })
        .collect();
    let of = |purposes: &[Purpose]| {
        let ids: Vec<i64> = routes.iter().filter(|(_, route)| purposes.contains(&route.purpose)).map(|(id, _)| *id).collect();
        serde_json::to_string(&ids)
    };
    let requests = if sums_complete(conn)? { "usage_session_days" } else { "usage_events" };
    let sent = |list: &str| format!("EXISTS (SELECT 1 FROM {requests} d WHERE d.session=s.id AND d.route IN (SELECT value FROM json_each({list})))");
    let names: HashMap<i64, String> = conn
        .prepare(&format!(
            "SELECT s.id,s.value FROM json_each(?1) asked CROSS JOIN usage_sessions s ON s.id=asked.value WHERE {} OR NOT {}",
            sent("?2"),
            sent("?3"),
        ))?
        .query_map(params![serde_json::to_string(&known)?, of(&[Purpose::Conversation])?, of(&[Purpose::Agent, Purpose::Background])?], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?
        .collect::<std::result::Result<_, _>>()?;
    let mut rows: Vec<(String, Spent)> = by_root
        .into_iter()
        .filter_map(|(root, spent)| match root {
            Root::Session(id) => names.get(&id).map(|name| (name.clone(), spent)),
            Root::Named(name) => Some((name, spent)),
        })
        .collect();
    rows.sort_by(|(a_id, a), (b_id, b)| b.bucket.cost_usd.total_cmp(&a.bucket.cost_usd).then(b.bucket.turns.total_cmp(&a.bucket.turns)).then(a_id.cmp(b_id)));
    Ok(rows)
}

fn read_routes(conn: &Connection) -> Result<HashMap<i64, Route>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT r.id,json_extract(r.signature,'$[0]'),json_extract(r.signature,'$[1]'),json_extract(r.signature,'$[7]'),
            json_extract(r.signature,'$[4]'),{unknown},COALESCE(json_extract(r.signature,'$[3]'),'')
         FROM usage_routes r WHERE json_extract(r.signature,'$[4]')<>'{NO_USAGE_COST_SOURCE}'",
        unknown = input_unknown_sql("r.signature"),
    ))?;
    let rows = stmt.query_map([], |row| {
        let route = Route {
            provider: row.get(1)?,
            model: row.get(2)?,
            rank: row.get(3)?,
            cost_source: row.get(4)?,
            unmeasured: row.get(5)?,
            purpose: purpose_of(&row.get::<_, String>(6)?),
        };
        Ok((row.get(0)?, route))
    })?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

/// The sums of whole days, of the routes a rollup counts on each ([`BEST_SQL`]); a background route's are left out.
fn read_day_sums(conn: &Connection, query: &RollupQuery, routes: &HashMap<i64, Route>) -> Result<Vec<SessionSums>> {
    let mut by_model: HashMap<(&str, &str, i64), Vec<i64>> = HashMap::new();
    for (id, route) in routes.iter().filter(|(_, route)| route.purpose.is_attributed()) {
        by_model.entry((&route.provider, &route.model, route.rank)).or_default().push(*id);
    }
    let mut counted: HashSet<(i64, i64)> = HashSet::new();
    let mut best = conn.prepare(BEST_SQL)?;
    let mut rows = best.query(params![query.from_day, query.to_day])?;
    while let Some(row) = rows.next()? {
        let (day, provider, model): (String, String, String) = (row.get(0)?, row.get(1)?, row.get(2)?);
        let day = day_number(&day)?;
        for route in by_model.get(&(provider.as_str(), model.as_str(), row.get(3)?)).into_iter().flatten() {
            counted.insert((day, *route));
        }
    }
    let asked: Vec<i64> = by_model.into_values().flatten().collect();
    let mut stmt = conn.prepare(
        "SELECT day,session,route,turns,input,output,cache_read,cache_write,cost_usd,speed_output,speed_ms
         FROM usage_session_days WHERE day BETWEEN ?1 AND ?2 AND route IN (SELECT value FROM json_each(?3))",
    )?;
    let mut rows = stmt.query(params![day_number(&query.from_day)?, day_number(&query.to_day)?, serde_json::to_string(&asked)?])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let (session, route) = (row.get(1)?, row.get(2)?);
        if !counted.contains(&(row.get(0)?, route)) {
            continue;
        }
        out.push(SessionSums {
            session,
            route,
            turns: row.get(3)?,
            input: row.get(4)?,
            output: row.get(5)?,
            cache_read: row.get(6)?,
            cache_write: row.get(7)?,
            cost_usd: row.get(8)?,
            speed_output: row.get(9)?,
            speed_ms: row.get(10)?,
        });
    }
    Ok(out)
}
