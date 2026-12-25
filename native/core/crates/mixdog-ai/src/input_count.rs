//! The provider's own count of the fixed parts of a request (its instructions, its tools), taken with the free counting call
//! of the route ([`InputCount`]) and kept by content: a part is counted once per provider and model, and only a part whose
//! text changed is counted again. A reader gets what is known at once; what is missing is counted behind it, one call at a
//! time per provider and model, and shows at a later read.

use std::collections::HashMap;
use std::collections::VecDeque;
use std::hash::Hash;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::PoisonError;
use std::sync::Weak;
use std::time::Duration;

use mixdog_core_api::domain::input_count::CountOn;
use mixdog_core_api::domain::input_count::InputCount;
use mixdog_core_api::domain::provider::AccountRouting;
use mixdog_core_api::domain::provider::Content;
use mixdog_core_api::domain::provider::DeliveryState;
use mixdog_core_api::domain::provider::ErrorKind;
use mixdog_core_api::domain::provider::Message;
use mixdog_core_api::domain::provider::ModelRequest;
use mixdog_core_api::domain::provider::ProviderAdapter;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_api::domain::provider::RequestOptions;
use mixdog_core_api::domain::provider::Role;
use mixdog_core_api::domain::provider::ToolDefinition;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;
use sha2::Digest;
use sha2::Sha256;

/// Parts kept, oldest dropped first: a dropped one is counted again when it is next read.
const KEPT_COUNTS: usize = 256;
/// Routes whose wait after a failed count is kept, oldest dropped first.
const KEPT_WAITS: usize = 256;
/// How long a route is left alone after a count it could not take, where the provider names no wait.
const HOLD_OFF: Duration = Duration::from_secs(10 * 60);

/// The body of a counting call: `keys` of the request's own body, in this order.
pub(crate) fn counted_body(body: &Map<String, Value>, keys: &[&str]) -> Vec<u8> {
    let counted: Map<String, Value> = keys.iter().filter_map(|key| Some(((*key).to_owned(), body.get(*key)?.clone()))).collect();
    serde_json::to_vec(&counted).expect("a JSON object with string keys always serializes")
}

/// The figure a counting call answered under `field`.
pub(crate) fn counted_tokens(body: &[u8], field: &str) -> Result<u64, ProviderError> {
    serde_json::from_slice::<Value>(body).ok().and_then(|answer| answer.get(field)?.as_u64()).ok_or_else(|| {
        let mut err = ProviderError::new(ErrorKind::Unknown, DeliveryState::Accepted);
        err.message = format!("the count names no {field}");
        err
    })
}

/// One fixed part of a request.
#[derive(Clone, PartialEq, Debug)]
pub enum Part {
    /// Text the request carries in its instructions.
    Text(String),
    /// Tool definitions. What a request pays once for having tools at all is counted with the part that says so.
    Tools { tools: Vec<ToolDefinition>, with_overhead: bool },
}

/// The route the parts are sent on, and the session whose request they are of.
#[derive(Clone, PartialEq, Debug)]
pub struct CountRoute {
    pub provider: String,
    pub model: String,
    pub account_pin: Option<String>,
    pub session_id: String,
    /// The provider's newest routing in the session's history, which its next send is bound by.
    pub bound: Option<AccountRouting>,
}

type Key = [u8; 32];

/// The newest `limit` values, oldest dropped first.
pub(crate) struct Kept<K, V> {
    values: HashMap<K, V>,
    order: VecDeque<K>,
    limit: usize,
}

impl<K: Clone + Eq + Hash, V> Kept<K, V> {
    pub(crate) fn new(limit: usize) -> Self {
        Self { values: HashMap::new(), order: VecDeque::new(), limit }
    }

    pub(crate) fn get(&self, key: &K) -> Option<&V> {
        self.values.get(key)
    }

    pub(crate) fn keep(&mut self, key: K, value: V) {
        if self.values.insert(key.clone(), value).is_none() {
            self.order.push_back(key);
        }
        while self.order.len() > self.limit {
            if let Some(oldest) = self.order.pop_front() {
                self.values.remove(&oldest);
            }
        }
    }
}

/// What one term of a count is of. A part is the difference between a request with it and one without.
enum Term {
    /// A request with one short message and nothing else.
    Base,
    Text(String),
    Tools(Vec<ToolDefinition>),
    /// What having any tool adds, apart from the tools themselves.
    ToolOverhead,
}

impl Term {
    fn key(&self, route: &CountRoute) -> Key {
        let (kind, content) = match self {
            Self::Base => ("base", String::new()),
            Self::Text(text) => ("text", text.clone()),
            Self::Tools(tools) => ("tools", json!(tools.iter().map(tool_identity).collect::<Vec<_>>()).to_string()),
            Self::ToolOverhead => ("overhead", String::new()),
        };
        let mut hash = Sha256::new();
        for field in [route.provider.as_str(), &route.model, kind, &content] {
            hash.update((field.len() as u64).to_le_bytes());
            hash.update(field.as_bytes());
        }
        hash.finalize().into()
    }
}

fn tool_identity(tool: &ToolDefinition) -> Value {
    json!([tool.name, tool.description, tool.input_schema, tool.freeform.as_ref().map(|form| json!([form.description, form.grammar]))])
}

/// Sessions whose counts wait for the ones made now, oldest dropped past it: a dropped one is counted at its next read.
const QUEUED_SESSIONS: usize = 8;

/// The batches that wait, the newest one of each session.
pub(crate) struct Queue<T>(VecDeque<(String, T)>);

impl<T> Default for Queue<T> {
    fn default() -> Self {
        Self(VecDeque::new())
    }
}

impl<T> Queue<T> {
    /// Queues `session`'s batch in the place of its earlier one.
    pub(crate) fn put(&mut self, session: &str, batch: T) {
        match self.0.iter_mut().find(|(waiting, _)| waiting == session) {
            Some((_, waiting)) => *waiting = batch,
            None => self.0.push_back((session.to_owned(), batch)),
        }
        while self.0.len() > QUEUED_SESSIONS {
            self.0.pop_front();
        }
    }

    /// The oldest batch that `takes`.
    pub(crate) fn next(&mut self, takes: impl Fn(&T) -> bool) -> Option<T> {
        let at = self.0.iter().position(|(_, batch)| takes(batch))?;
        self.0.remove(at).map(|(_, batch)| batch)
    }
}

/// The sessions with counts still to come, for a reader that waits for the last of them.
pub struct CountWatch {
    /// Each session's batches, queued or running.
    sessions: tokio::sync::watch::Sender<HashMap<String, usize>>,
}

impl CountWatch {
    pub fn new() -> Arc<Self> {
        Arc::new(Self { sessions: tokio::sync::watch::Sender::new(HashMap::new()) })
    }

    pub fn counting(&self, session: &str) -> bool {
        self.sessions.borrow().contains_key(session)
    }

    /// Returns once no count of `session` is still to come, made or given up.
    pub async fn settled(&self, session: &str) {
        // The sender lives as long as `self`.
        let _ = self.sessions.subscribe().wait_for(|sessions| !sessions.contains_key(session)).await;
    }

    pub(crate) fn begin(self: &Arc<Self>, session: &str) -> Coming {
        self.sessions.send_modify(|sessions| *sessions.entry(session.to_owned()).or_default() += 1);
        Coming { watch: Arc::clone(self), session: session.to_owned() }
    }
}

/// A batch of a session's counts, still to come until it is dropped.
pub(crate) struct Coming {
    watch: Arc<CountWatch>,
    session: String,
}

impl Drop for Coming {
    fn drop(&mut self) {
        self.watch.sessions.send_modify(|sessions| {
            if let Some(batches) = sessions.get_mut(&self.session) {
                *batches -= 1;
                if *batches == 0 {
                    sessions.remove(&self.session);
                }
            }
        });
    }
}

/// A provider and one of its models.
type Name = (String, String);

/// The parts one read found uncounted.
struct Batch {
    route: CountRoute,
    missing: Vec<(Key, Term)>,
    _coming: Coming,
}

impl Batch {
    fn is_of(&self, name: &Name) -> bool {
        self.route.provider == name.0 && self.route.model == name.1
    }
}

struct State {
    /// `None`: the provider refused this content, which is not asked again.
    counts: Kept<Key, Option<u64>>,
    /// The counts running, each while its task holds the other end.
    counting: HashMap<Name, Weak<()>>,
    /// The batches of other reads, each until the count running on its route ends.
    queue: Queue<Batch>,
    /// The unix time in ms before which a route is not asked again.
    waits: Kept<Name, u64>,
}

impl Default for State {
    fn default() -> Self {
        Self { counts: Kept::new(KEPT_COUNTS), counting: HashMap::new(), queue: Queue::default(), waits: Kept::new(KEPT_WAITS) }
    }
}

/// Why a run of counts ended before its last one.
enum Stopped {
    /// The session the parts are of is over: nothing more of it is sent.
    SessionEnded,
    Failed(ProviderError),
}

impl From<ProviderError> for Stopped {
    fn from(error: ProviderError) -> Self {
        Self::Failed(error)
    }
}

type AdapterOf = dyn Fn(&str) -> Option<Arc<dyn ProviderAdapter>> + Send + Sync;
type SessionOpen = dyn Fn(&str) -> bool + Send + Sync;

/// The counts of the process, over the adapters its turns are sent through.
pub struct PartCounter {
    adapter_of: Box<AdapterOf>,
    session_open: Box<SessionOpen>,
    watch: Arc<CountWatch>,
    state: Mutex<State>,
}

impl PartCounter {
    /// `session_open`: whether a session is neither closed nor deleted. It is asked before every call.
    pub fn new(
        adapter_of: impl Fn(&str) -> Option<Arc<dyn ProviderAdapter>> + Send + Sync + 'static,
        session_open: impl Fn(&str) -> bool + Send + Sync + 'static,
        watch: Arc<CountWatch>,
    ) -> Arc<Self> {
        Arc::new(Self { adapter_of: Box::new(adapter_of), session_open: Box::new(session_open), watch, state: Mutex::default() })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The provider's count of each part, `None` for one that is not known. Answers from what was counted before; the parts
    /// missing there are counted behind the answer, on a route that has a counting call.
    pub fn counts(self: &Arc<Self>, route: &CountRoute, parts: Vec<Part>) -> Vec<Option<u64>> {
        let wanted: Vec<(Term, bool)> = parts
            .into_iter()
            .map(|part| match part {
                Part::Text(text) => (Term::Text(text), false),
                Part::Tools { tools, with_overhead } => (Term::Tools(tools), with_overhead),
            })
            .collect();
        if wanted.is_empty() {
            return Vec::new();
        }
        let tools = wanted.iter().any(|(term, _)| matches!(term, Term::Tools(_)));
        let mut state = self.state();
        let overhead = state.counts.get(&Term::ToolOverhead.key(route)).copied().flatten();
        let keyed: Vec<(Key, Term, bool)> = wanted.into_iter().map(|(term, with_overhead)| (term.key(route), term, with_overhead)).collect();
        let known = keyed
            .iter()
            .map(|(key, term, with_overhead)| {
                let tokens = state.counts.get(key).copied().flatten()?;
                match term {
                    Term::Tools(_) if *with_overhead => Some(tokens),
                    Term::Tools(_) => Some(tokens.saturating_sub(overhead?)),
                    _ => Some(tokens),
                }
            })
            .collect();
        let mut missing: Vec<(Key, Term)> = keyed.into_iter().filter(|(key, _, _)| state.counts.get(key).is_none()).map(|(key, term, _)| (key, term)).collect();
        let overhead_key = Term::ToolOverhead.key(route);
        if tools && state.counts.get(&overhead_key).is_none() {
            missing.push((overhead_key, Term::ToolOverhead));
        }
        if missing.is_empty() {
            return known;
        }
        let name = (route.provider.clone(), route.model.clone());
        if state.waits.get(&name).is_some_and(|until| crate::wall::now_ms() < *until) || self.adapter(route).is_none() {
            return known;
        }
        let batch = Batch { route: route.clone(), missing, _coming: self.watch.begin(&route.session_id) };
        if state.counting.get(&name).is_some_and(|task| task.strong_count() > 0) {
            state.queue.put(&route.session_id, batch);
            return known;
        }
        let running = Arc::new(());
        state.counting.insert(name, Arc::downgrade(&running));
        drop(state);
        let counter = Arc::clone(self);
        drop(mixdog_rt::spawn("ai.input-count", mixdog_rt::TaskClass::Work, async move {
            let mut next = Some(batch);
            while let Some(batch) = next {
                next = counter.count(batch).await;
            }
            drop(running);
        }));
        known
    }

    /// The adapter of `route`, where it has a counting call.
    fn adapter(&self, route: &CountRoute) -> Option<Arc<dyn ProviderAdapter>> {
        (self.adapter_of)(&route.provider).filter(|adapter| adapter.input_count().is_some_and(|count| count.counts(&route.model)))
    }

    /// Counts one batch and answers the next one queued for its route, `None` once the run is over.
    async fn count(&self, batch: Batch) -> Option<Batch> {
        let Batch { route, missing, _coming } = batch;
        let name = (route.provider.clone(), route.model.clone());
        let ended = self.count_batch(&route, missing).await;
        let mut state = self.state();
        if let Err(Stopped::Failed(error)) = ended {
            // The provider's own text may repeat what it was sent.
            tracing::debug!(provider = %route.provider, status = ?error.status, kind = ?error.kind, "input count failed");
            let until = match error.status {
                Some(404 | 405 | 501) => u64::MAX,
                _ => crate::wall::now_ms().saturating_add(u64::try_from(error.retry_after.unwrap_or(HOLD_OFF).as_millis()).unwrap_or(u64::MAX)),
            };
            while state.queue.next(|waiting| waiting.is_of(&name)).is_some() {}
            state.waits.keep(name.clone(), until);
        }
        let next = state.queue.next(|waiting| waiting.is_of(&name));
        if next.is_none() {
            state.counting.remove(&name);
        }
        next
    }

    /// Counts `missing` on the account the session's own sends go out on, the same one for all of them.
    async fn count_batch(&self, route: &CountRoute, mut missing: Vec<(Key, Term)>) -> Result<(), Stopped> {
        {
            // A batch before this one may have counted some.
            let state = self.state();
            missing.retain(|(key, _)| state.counts.get(key).is_none());
        }
        let Some(adapter) = self.adapter(route).filter(|_| !missing.is_empty()) else { return Ok(()) };
        let Some(count) = adapter.input_count() else { return Ok(()) };
        self.still_open(route)?;
        let mut send = request(route, None, Vec::new());
        send.options.session_id = Some(route.session_id.clone());
        for message in &mut send.messages {
            message.account_routing.clone_from(&route.bound);
        }
        match count.count_on(&send).await? {
            CountOn::This => self.count_each(count, route, missing).await,
            CountOn::Account(engine) => match engine.input_count() {
                Some(count) => self.count_each(count, route, missing).await,
                None => Ok(()),
            },
            CountOn::Nowhere => Ok(()),
        }
    }

    fn still_open(&self, route: &CountRoute) -> Result<(), Stopped> {
        if (self.session_open)(&route.session_id) { Ok(()) } else { Err(Stopped::SessionEnded) }
    }

    /// Counts `missing` one call at a time. A part the provider refuses is set aside and the next one asked; any other
    /// failure ends the run.
    async fn count_each(&self, count: &dyn InputCount, route: &CountRoute, missing: Vec<(Key, Term)>) -> Result<(), Stopped> {
        let ask = |system: Option<String>, tools: Vec<ToolDefinition>| async move {
            self.still_open(route)?;
            count.count_input(&request(route, system, tools)).await.map_err(Stopped::Failed)
        };
        let base_key = Term::Base.key(route);
        let held = self.state().counts.get(&base_key).copied().flatten();
        let base = match held {
            Some(base) => base,
            None => {
                let base = ask(None, Vec::new()).await?;
                self.state().counts.keep(base_key, Some(base));
                base
            }
        };
        for (key, term) in missing {
            let counted = match term {
                Term::Base => continue,
                Term::Text(text) => ask(Some(text), Vec::new()).await,
                Term::Tools(tools) => ask(None, tools).await,
                Term::ToolOverhead => {
                    let [first, second] = ["first", "second"].map(probe_tool);
                    let pair = ask(None, vec![first.clone(), second.clone()]).await?;
                    Ok((ask(None, vec![first]).await? + ask(None, vec![second]).await?).saturating_sub(pair))
                }
            };
            match counted {
                Ok(tokens) => self.state().counts.keep(key, Some(tokens.saturating_sub(base))),
                Err(Stopped::Failed(error)) if matches!(error.status, Some(400 | 413 | 422)) => self.state().counts.keep(key, None),
                Err(stopped) => return Err(stopped),
            }
        }
        Ok(())
    }
}

fn request(route: &CountRoute, system: Option<String>, tools: Vec<ToolDefinition>) -> ModelRequest {
    let system = system.map(|text| Message::new(Role::System, Content::Text(text.into())));
    ModelRequest {
        model: route.model.clone(),
        messages: system.into_iter().chain([Message::new(Role::User, Content::Text(".".to_owned().into()))]).collect(),
        tools,
        options: RequestOptions { account_pin: route.account_pin.clone(), ..RequestOptions::default() },
    }
}

fn probe_tool(name: &str) -> ToolDefinition {
    ToolDefinition {
        name: name.to_owned(),
        description: name.to_owned(),
        input_schema: json!({ "type": "object", "properties": { "value": { "type": "string" } } }),
        defer_loading: false,
        freeform: None,
    }
}

#[cfg(test)]
#[path = "input_count_tests.rs"]
mod tests;
