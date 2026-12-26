use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use mixdog_agent::compact::sizes::CompactSizes;
use mixdog_agent::compact::summary_run::{SummaryFailure, SummaryResponse, SummaryRoute};
use mixdog_agent::env::Clock;
use mixdog_agent::fork::{forked_request_stubbed, send_forked};
use mixdog_agent::response::ModelResponse;
use mixdog_ai::service::routes::{CacheLifetime, compaction_cache_cold_at, compaction_cache_warm, request_cache_lifetime};
use mixdog_core_api::domain::provider::{ModelRequest, ProviderAdapter};
use mixdog_core_api::ids::ThreadId;
use mixdog_core_session::session::SystemClock;
use mixdog_core_session::session::turn_ops::{SIDE_QUESTION_NO_REQUEST, SideEnd, SideFailure, SideQuestions, SideReply, SideRun};
use mixdog_rt::CancellationToken;

use super::side_requests::RequestFork;
use super::summary_routes::{ForkSender, SavedRequest};
use super::warm_ports::{StoredIdentity, StoredSend, WarmStore};

/// A request a side question forks (`sideQuestionRequestSnapshot`): the request as the loop sent it
/// and the provider that sent it.
#[derive(Clone)]
pub struct SideMaterial {
    /// Shared with the fork sender captured beside it ([`super::side_requests::RequestFork`]) and with the loop that sent it:
    /// the request as sent, which may end with its tail reminder; what the store means by it is the request without that
    /// reminder ([`mixdog_agent::kept_messages`], [`mixdog_agent::without_tail_reminder`]).
    pub request: Arc<ModelRequest>,
    pub provider: Arc<dyn ProviderAdapter>,
}

/// The least time before a cache stops counting as warm that an idle session's summary starts.
const IDLE_PREP_LEAD_MIN_MS: u64 = 30_000;

struct Entry {
    request: SavedRequest,
    held: Held,
    /// The reply the request produced; `None` until its send settles with an answer.
    reply: Option<ModelResponse>,
    /// A side question may fork it; an agent-owned session's request is kept for its compaction fork only (`/btw` is a
    /// Lead command).
    askable: bool,
}

/// The request a slot forks.
enum Held {
    /// As the loop sent it, with the sender captured beside it.
    Sent { sender: Arc<dyn ForkSender>, side: SideMaterial },
    /// Its run's rows are saved and the store gives it again: read back from the store at each fork, byte for byte.
    Stored { provider: Arc<dyn ProviderAdapter>, identity: Box<StoredIdentity>, store: Arc<dyn WarmStore> },
}

impl Entry {
    fn sender(&self, thread: &ThreadId) -> Arc<dyn ForkSender> {
        match &self.held {
            Held::Sent { sender, .. } => sender.clone(),
            Held::Stored { provider, identity, store } => Arc::new(StoredFork {
                thread: thread.clone(),
                provider_name: self.request.provider_name.clone(),
                provider: provider.clone(),
                identity: identity.as_ref().clone(),
                store: store.clone(),
                reply: self.reply.clone(),
                summary_tokens: CompactSizes::of(!self.askable).summary,
            }),
        }
    }
}

/// The fork of a slot whose request is read back from the store.
struct StoredFork {
    thread: ThreadId,
    provider_name: String,
    provider: Arc<dyn ProviderAdapter>,
    identity: StoredIdentity,
    store: Arc<dyn WarmStore>,
    reply: Option<ModelResponse>,
    summary_tokens: u64,
}

#[async_trait]
impl ForkSender for StoredFork {
    async fn send(&self, route: &SummaryRoute, shorter: bool) -> Result<SummaryResponse, SummaryFailure> {
        let request = stored_request(&self.thread, &self.identity, &self.store).await.ok_or(SummaryFailure::NotSent)?;
        let fork = RequestFork {
            thread: self.thread.clone(),
            provider_name: self.provider_name.clone(),
            provider: self.provider.clone(),
            request: Arc::new(request),
            reply: Arc::new(Mutex::new(self.reply.clone())),
            summary_tokens: self.summary_tokens,
        };
        fork.send(route, shorter).await
    }
}

/// The request `identity` names, read back from the store.
async fn stored_request(thread: &ThreadId, identity: &StoredIdentity, store: &Arc<dyn WarmStore>) -> Option<ModelRequest> {
    let stored = store.last_sent(thread.as_str()).await;
    store.keep_book(thread.as_str());
    identity.request(stored.ok()??)
}

/// One captured request. Its identity is the allocation: a failed send restores only its own
/// predecessor, and a settle reaches the request itself even after a later capture displaced it
/// (the displaced one comes back, settled, if that later send fails).
type Slot = Arc<Mutex<Entry>>;

fn lock(slot: &Slot) -> std::sync::MutexGuard<'_, Entry> {
    slot.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What a capture holds; [`SideQuestionStore::settle`] and [`SideQuestionStore::discard`] take it
/// back. `previous` is what the capture displaced (`None`: the session had no request).
pub struct Capture {
    thread: String,
    slot: Slot,
    previous: Option<Slot>,
}

/// The cache warmer as the store tells it of the main loop's sends (`side-question-store.mjs`): every send, the askable or
/// not, its settled reply, and the end of its prefix.
pub trait SendWarmth: Send + Sync {
    /// `noteCacheWarmActivity`: a request of the main loop is going out.
    fn sending(&self, thread: &ThreadId, provider_name: &str, side: &SideMaterial, sent_at: u64);
    /// `armCacheWarm`: that request settled with `reply`.
    fn settled(&self, thread: &ThreadId, provider_name: &str, side: &SideMaterial, sent_at: u64, reply: &ModelResponse);
    /// `forgetCacheWarm`: the session's chain ends with its durable touch (a rewrite, a route change, a tombstone), loaded
    /// or not.
    fn forget(&self, thread: &ThreadId);
    /// `cancelCacheWarm`: the chain ends and the touch stays for the restart re-arm (a detach).
    fn cancel(&self, thread: &ThreadId);
    /// What the sessions store, which a saved request let go is read back from; `None`: nothing is let go.
    fn stored(&self) -> Option<Arc<dyn WarmStore>> {
        None
    }
    /// Whether the session's chain holds the request its loop sent, which [`Self::rested`] could let go.
    fn holds_sent(&self, _thread: &ThreadId) -> bool {
        false
    }
    /// The session rested: the chain lets go of a sent request `stored` gives again, its schedule undisturbed.
    fn rested(&self, _thread: &ThreadId, _stored: &StoredSend) {}
    /// When the session's warm chain last read the cache `account_id` holds of a request sent on `provider_name`/`model`, the
    /// warm repeating that request's prefix; `None` with no such chain.
    fn touched_at(&self, _thread: &ThreadId, _provider_name: &str, _model: &str, _account_id: &str) -> Option<u64> {
        None
    }
    /// A compaction fork of the request sent on `provider_name`/`model` (served by `account_id`) read its cached prefix at
    /// `at` (epoch ms): the chain counts it as its own warm read.
    fn forked_read(&self, _thread: &ThreadId, _provider_name: &str, _model: &str, _account_id: &str, _at: u64) {}
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct AcpHandoffOverflow {
    seated: (String, String),
    failed_available_room_bytes: usize,
}

#[derive(Default)]
pub struct SideQuestionStore {
    requests: Mutex<HashMap<String, Slot>>,
    acp_handoff_overflows: Mutex<HashMap<String, AcpHandoffOverflow>>,
    warm: std::sync::OnceLock<Arc<dyn SendWarmth>>,
    ended: std::sync::OnceLock<SideEndHook>,
    /// Each session's background summary, held across its turns.
    preps: Mutex<HashMap<String, Arc<mixdog_agent::compact::prep::SummaryPrep>>>,
}
type SideEndHook = Box<dyn Fn(&ThreadId, SideEnd) + Send + Sync>;

fn is_bot_home(thread: &str) -> bool {
    !mixdog_store::agent_mode::agent_id_of_home_session(thread).is_empty()
}

/// Nothing is held in `prep`, its thread closed, and no run of a thread loaded since has it in hand.
fn left_behind(prep: &Arc<mixdog_agent::compact::prep::SummaryPrep>) -> bool {
    prep.closed() && !prep.holds() && Arc::strong_count(prep) == 1
}

/// The fork of a session with no saved request. A compaction only sends it for a request that
/// `SessionFork` found forkable, so reaching it is a bug of the caller.
pub(crate) struct NoSavedRequest;

#[async_trait]
impl ForkSender for NoSavedRequest {
    async fn send(&self, _: &SummaryRoute, _: bool) -> Result<SummaryResponse, SummaryFailure> {
        Err(SummaryFailure::Failed("no saved request to fork".to_owned()))
    }
}

/// The same slot that supplied the fork's token count and route. A replacement or rewrite
/// while the summary route is being resolved must not send the superseded prefix.
struct CompactionFork {
    store: Arc<SideQuestionStore>,
    thread: ThreadId,
    slot: Slot,
    /// A compaction at the trigger forks only the session's latest request; a background summary forks the one it was
    /// started on, whose cache stays readable after the loop sent the next.
    current_only: bool,
}

#[async_trait]
impl ForkSender for CompactionFork {
    async fn send(&self, route: &SummaryRoute, shorter: bool) -> Result<SummaryResponse, SummaryFailure> {
        let (sender, provider_name, model, account) = {
            let requests = self.store.requests();
            let entry = lock(&self.slot);
            let superseded = requests.get(self.thread.as_str()).is_none_or(|current| !Arc::ptr_eq(current, &self.slot));
            if (self.current_only && superseded) || !entry.request.settled || entry.request.compacted {
                return Err(SummaryFailure::NotSent);
            }
            let account = entry.reply.as_ref().and_then(|reply| reply.account_routing.as_ref()).map(|routing| routing.account_id.clone());
            (entry.sender(&self.thread), entry.request.provider_name.clone(), entry.request.model.clone(), account.unwrap_or_default())
        };
        let sent_at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_millis() as u64);
        let response = sender.send(route, shorter).await?;
        // The fork read the session's cached prefix: the entry lives from this read, so the warm chain plans from it.
        if response.usage.as_ref().is_some_and(|usage| usage.cache_read_tokens > 0)
            && let Some(warm) = self.store.warm.get()
        {
            warm.forked_read(&self.thread, &provider_name, &model, &account, sent_at);
        }
        Ok(response)
    }
}

impl SideQuestionStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn requests(&self) -> std::sync::MutexGuard<'_, HashMap<String, Slot>> {
        self.requests.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn acp_handoff_overflows(&self) -> std::sync::MutexGuard<'_, HashMap<String, AcpHandoffOverflow>> {
        self.acp_handoff_overflows.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn preps(&self) -> std::sync::MutexGuard<'_, HashMap<String, Arc<mixdog_agent::compact::prep::SummaryPrep>>> {
        self.preps.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn acp_handoff_room_floor(&self, thread: &ThreadId, seated: &(String, String)) -> Option<usize> {
        let mut overflows = self.acp_handoff_overflows();
        match overflows.get(thread.as_str()) {
            Some(entry) if entry.seated == *seated => Some(entry.failed_available_room_bytes.saturating_add(1)),
            Some(_) => {
                overflows.remove(thread.as_str());
                None
            }
            None => None,
        }
    }

    pub(crate) fn record_acp_handoff_overflow(&self, thread: &ThreadId, seated: &(String, String), available_room_bytes: usize) {
        let mut overflows = self.acp_handoff_overflows();
        match overflows.get_mut(thread.as_str()) {
            Some(entry) if entry.seated == *seated => {
                entry.failed_available_room_bytes = entry.failed_available_room_bytes.max(available_room_bytes);
            }
            _ => {
                overflows.insert(thread.as_str().to_owned(), AcpHandoffOverflow { seated: seated.clone(), failed_available_room_bytes: available_room_bytes });
            }
        }
    }

    pub(crate) fn clear_acp_handoff_overflow(&self, thread: &ThreadId) {
        self.acp_handoff_overflows().remove(thread.as_str());
    }
    /// The process's cache warmer, bound once after it is built (it reads this store's request source).
    pub fn bind_warm(&self, warm: Arc<dyn SendWarmth>) {
        let _ = self.warm.set(warm);
    }

    /// `captureSideQuestionRequest`: records the request the loop is sending as the session's
    /// latest. An agent-owned session's is kept for its compaction fork only, never for a side question (`/btw` is a Lead
    /// command). The request starts unsettled and uncompacted.
    pub fn capture(&self, thread: &ThreadId, request: SavedRequest, sender: Arc<dyn ForkSender>, side: SideMaterial, agent_owner: bool) -> Capture {
        let request = SavedRequest { settled: false, compacted: false, ..request };
        if let Some(warm) = self.warm.get() {
            warm.sending(thread, &request.provider_name, &side, request.sent_at);
        }
        let slot: Slot = Arc::new(Mutex::new(Entry { request, held: Held::Sent { sender, side }, reply: None, askable: !agent_owner }));
        let previous = self.requests().insert(thread.as_str().to_owned(), slot.clone());
        Capture { thread: thread.as_str().to_owned(), slot, previous }
    }

    /// `handle.settle(response)`: the reply settled with an answer (`response` truthy). It sets the
    /// captured request itself, wherever it now is, and a settled one arms the session's next warm.
    pub fn settle(&self, capture: &Capture, response: Option<ModelResponse>) {
        let mut entry = lock(&capture.slot);
        entry.request.settled = response.is_some();
        entry.reply = response;
        drop(entry);
        self.arm(capture);
    }

    /// [`SideQuestionStore::settle`] that also records the tokens of the forked messages plus the
    /// tool-schema reserve a compaction summary weighs against its route's window (`promptTokens`
    /// of `summarizeOnSharedPrefix`).
    pub fn settle_measured(&self, capture: &Capture, response: Option<ModelResponse>, prompt_tokens: u64) {
        let mut entry = lock(&capture.slot);
        entry.request.settled = response.is_some();
        entry.request.prompt_tokens = prompt_tokens;
        entry.reply = response;
        drop(entry);
        self.arm(capture);
    }

    fn arm(&self, capture: &Capture) {
        let Some(warm) = self.warm.get() else { return };
        let (provider_name, side, sent_at, reply) = {
            let entry = lock(&capture.slot);
            let (Some(reply), Held::Sent { side, .. }) = (entry.reply.clone(), &entry.held) else { return };
            (entry.request.provider_name.clone(), side.clone(), entry.request.sent_at, reply)
        };
        warm.settled(&ThreadId::from(capture.thread.as_str()), &provider_name, &side, sent_at, &reply);
    }

    /// The saved material and reply, together with the slot a retry may invalidate; `None` also when the store no longer
    /// gives a request it let go.
    async fn side_request(&self, thread: &ThreadId) -> Option<(Slot, SideMaterial, Option<ModelResponse>)> {
        let slot = self.askable(thread)?;
        let (material, reply) = self.material(thread, &slot).await?;
        Some((slot, material, reply))
    }

    /// The request a side question of `thread` forks now, and its reply.
    #[cfg(test)]
    pub(crate) async fn side_material(&self, thread: &ThreadId) -> Option<(SideMaterial, Option<ModelResponse>)> {
        self.side_request(thread).await.map(|(_, material, reply)| (material, reply))
    }

    /// Whether `thread`'s slot still holds its request as sent.
    #[cfg(test)]
    pub(crate) fn holds_sent(&self, thread: &ThreadId) -> bool {
        self.current(thread).is_some_and(|slot| matches!(lock(&slot).held, Held::Sent { .. }))
    }

    /// The request `slot` forks and its reply: as held, or read back from the store.
    async fn material(&self, thread: &ThreadId, slot: &Slot) -> Option<(SideMaterial, Option<ModelResponse>)> {
        let (provider, identity, store, reply) = {
            let entry = lock(slot);
            match &entry.held {
                Held::Sent { side, .. } => return Some((side.clone(), entry.reply.clone())),
                Held::Stored { provider, identity, store } => (provider.clone(), identity.as_ref().clone(), store.clone(), entry.reply.clone()),
            }
        };
        let request = stored_request(thread, &identity, &store).await?;
        Some((SideMaterial { request: Arc::new(request), provider }, reply))
    }

    /// The session rested. What the slot and the warm chain hold as the loop sent it is let go when the store gives it again
    /// byte for byte, read once for both: the slot then reads it back at each fork. A slot request the store does not give
    /// again goes, and a later side question rebuilds from committed history via [`NextMainRequest::next`]. The warm chain's
    /// schedule and `on_end` are left alone.
    pub async fn rest(&self, thread: &ThreadId) {
        let slot = self.current(thread);
        let sent = slot.as_ref().and_then(|slot| {
            let entry = lock(slot);
            match &entry.held {
                Held::Sent { side, .. } => Some((side.request.clone(), entry.request.provider_name.clone())),
                Held::Stored { .. } => None,
            }
        });
        let warm = self.warm.get().cloned();
        let store = warm.as_ref().and_then(|warm| warm.stored());
        let warm_sent = warm.as_ref().is_some_and(|warm| warm.holds_sent(thread));
        let stored = match &store {
            Some(store) if sent.is_some() || warm_sent => {
                let read = store.last_sent(thread.as_str()).await;
                store.keep_book(thread.as_str());
                read.ok().flatten()
            }
            _ => None,
        };
        if let (Some(slot), Some((request, provider_name))) = (&slot, &sent) {
            let identity = stored.as_ref().and_then(|stored| StoredIdentity::of(provider_name, request, stored));
            self.let_go(thread, slot, request, identity, store);
        }
        if let (Some(warm), Some(stored)) = (&warm, &stored) {
            warm.rested(thread, stored);
        }
    }

    /// `slot`'s request, still `sent` and still the session's, becomes the stored form `identity` names; with none it goes.
    fn let_go(&self, thread: &ThreadId, slot: &Slot, sent: &Arc<ModelRequest>, identity: Option<StoredIdentity>, store: Option<Arc<dyn WarmStore>>) {
        let mut requests = self.requests();
        if requests.get(thread.as_str()).is_none_or(|current| !Arc::ptr_eq(current, slot)) {
            return;
        }
        let mut entry = lock(slot);
        let provider = match &entry.held {
            Held::Sent { side, .. } if Arc::ptr_eq(&side.request, sent) => side.provider.clone(),
            _ => return,
        };
        let released = match (identity, store) {
            (Some(identity), Some(store)) => Some(std::mem::replace(&mut entry.held, Held::Stored { provider, identity: Box::new(identity), store })),
            _ => None,
        };
        drop(entry);
        if released.is_none() {
            requests.remove(thread.as_str());
        }
    }

    /// `handle.discard()`: the send failed, so the previous request is put back, if this capture's is
    /// still the session's.
    pub fn discard(&self, capture: Capture) {
        let mut requests = self.requests();
        if requests.get(&capture.thread).is_none_or(|current| !Arc::ptr_eq(current, &capture.slot)) {
            return;
        }
        match capture.previous {
            Some(previous) => requests.insert(capture.thread, previous),
            None => requests.remove(&capture.thread),
        };
    }

    fn current(&self, thread: &ThreadId) -> Option<Slot> {
        self.requests().get(thread.as_str()).cloned()
    }

    /// The session's request a side question may fork: none for an agent-owned session.
    fn askable(&self, thread: &ThreadId) -> Option<Slot> {
        self.current(thread).filter(|slot| lock(slot).askable)
    }

    /// `sideQuestionRequest(sessionId)`.
    pub fn saved_request(&self, thread: &ThreadId) -> Option<SavedRequest> {
        self.current(thread).map(|slot| lock(&slot).request.clone())
    }

    /// [`Self::saved_request`] a side question may fork.
    fn askable_request(&self, thread: &ThreadId) -> Option<SavedRequest> {
        self.askable(thread).map(|slot| lock(&slot).request.clone())
    }

    /// The sender of the session's saved request.
    pub fn fork_sender(&self, thread: &ThreadId) -> Arc<dyn ForkSender> {
        self.current(thread).map_or_else(|| Arc::new(NoSavedRequest) as Arc<dyn ForkSender>, |slot| lock(&slot).sender(thread))
    }

    /// Only the current entry is eligible. In particular, an unsettled entry must not make
    /// the summary silently fall back to an earlier turn's cached request. The cache it read was last read by the later of
    /// its own send and the warm chain's latest warm of its prefix on the account that served it (a displaced send settling
    /// late re-arms the chain on its own account).
    pub(crate) fn compaction_fork(self: &Arc<Self>, thread: &ThreadId) -> Option<(SavedRequest, Arc<dyn ForkSender>)> {
        self.fork_of(thread, true)
    }

    /// [`Self::compaction_fork`] for a background summary: its send goes on with the request it was started on after the
    /// loop sent a newer one.
    pub(crate) fn prep_fork(self: &Arc<Self>, thread: &ThreadId) -> Option<(SavedRequest, Arc<dyn ForkSender>)> {
        self.fork_of(thread, false)
    }

    fn fork_of(self: &Arc<Self>, thread: &ThreadId, current_only: bool) -> Option<(SavedRequest, Arc<dyn ForkSender>)> {
        let (mut saved, account_id, slot) = {
            let requests = self.requests();
            let slot = requests.get(thread.as_str())?;
            let entry = lock(slot);
            if !entry.request.settled || entry.request.compacted {
                return None;
            }
            let account_id = entry.reply.as_ref().and_then(|reply| reply.account_routing.as_ref()).map(|routing| routing.account_id.clone());
            (entry.request.clone(), account_id.unwrap_or_default(), slot.clone())
        };
        if let Some(touched) = self.warm.get().and_then(|warm| warm.touched_at(thread, &saved.provider_name, &saved.model, &account_id)) {
            saved.sent_at = saved.sent_at.max(touched);
        }
        let sender = CompactionFork { store: self.clone(), thread: thread.clone(), slot, current_only };
        Some((saved, Arc::new(sender)))
    }

    /// When the idle session's background summary starts: a twentieth of the lifetime (at least 30 s) before its last real
    /// request's cache stops counting as warm for a fork, so the summary's own send still reads it. A warm's read does not
    /// move it: a cache only the warmer keeps alive gets no summary. `None` for a cache that never expires, one that
    /// caches nothing, or no forkable request.
    pub fn idle_prep_at(&self, thread: &ThreadId) -> Option<u64> {
        let slot = self.current(thread)?;
        let entry = lock(&slot);
        let request = &entry.request;
        // An agent's session is rarely resumed and is reaped: a summary before its cache expires would go unused.
        if !entry.askable || !request.settled || request.compacted {
            return None;
        }
        let lifetime_ms = match request_cache_lifetime(&request.provider_name, request.cache_strategy.as_ref(), request.catalog_supports_prompt_caching) {
            CacheLifetime::Ms(ms) => ms,
            CacheLifetime::Forever => return None,
        };
        let cold_at = compaction_cache_cold_at(CacheLifetime::Ms(lifetime_ms), request.sent_at)?;
        Some(cold_at.saturating_sub(IDLE_PREP_LEAD_MIN_MS.max(lifetime_ms / 20)))
    }

    /// The session's background summary, made on first use and kept across its turns.
    pub fn summary_prep(&self, thread: &ThreadId) -> Arc<mixdog_agent::compact::prep::SummaryPrep> {
        self.preps().entry(thread.as_str().to_owned()).or_default().clone()
    }

    /// Stops the thread's background summary; what it spent waits for the thread's next run, or for its close
    /// ([`Self::close_prep`]).
    fn cancel_prep(&self, thread: &ThreadId, reason: &str) {
        let prep = self.preps().get(thread.as_str()).cloned();
        if let Some(prep) = prep {
            prep.cancel(thread.as_str(), reason);
        }
    }

    /// The thread's session ended (closed, unloaded or deleted): its background summary is stopped and let go, unless an
    /// unload kept it for the next message ([`Self::end`]), and what it spent goes to `record` (the usage ledger) now, or as
    /// a stopped summary ends.
    pub fn close_prep(&self, thread: &ThreadId, record: mixdog_agent::compact::prep::SpendRecorder) {
        let mut preps = self.preps();
        let kept = preps.get(thread.as_str()).is_some_and(|prep| prep.close(thread.as_str(), record));
        if !kept {
            preps.remove(thread.as_str());
        }
    }

    /// The bots' switch is off: the summaries written ahead for their resting chats, or still being written, are let go, and
    /// with them the unloaded chats' entries.
    pub(crate) fn drop_bot_idle_preps(&self) {
        self.preps().retain(|thread, prep| {
            if !is_bot_home(thread) {
                return true;
            }
            prep.drop_idle(thread);
            !left_behind(prep)
        });
    }

    /// `retireCompactionFork`: a compaction rewrote the transcript, so the saved request no longer
    /// holds the history a later compaction must summarize.
    pub fn retire_compaction_fork(&self, thread: &ThreadId) {
        if let Some(slot) = self.current(thread) {
            lock(&slot).request.compacted = true;
        }
        self.cancel_prep(thread, "compacted");
        self.clear_acp_handoff_overflow(thread);
        self.warm_end(thread, SideEnd::Transcript);
    }

    /// `forgetSideQuestion(id, { cancel })` for `end`: the saved request goes, and the session's cache warm as [`SideEnd`] says.
    pub fn end(&self, thread: &ThreadId, end: SideEnd) {
        self.requests().remove(thread.as_str());
        // A summary of a history that was rewound, rerouted or closed is never swapped in.
        match end {
            SideEnd::Transcript => self.cancel_prep(thread, "prefix_changed"),
            SideEnd::Route => self.cancel_prep(thread, "swap_unsupported"),
            // A bot's chat unloads long before its user's next message: its idle summary waits for that.
            SideEnd::Unload if is_bot_home(thread.as_str()) => {
                let prep = self.preps().get(thread.as_str()).cloned();
                if let Some(prep) = prep {
                    prep.unload(thread.as_str());
                }
            }
            SideEnd::Tombstone => {
                self.cancel_prep(thread, "closed");
                // An unloaded thread has no close still to come that would let its entry go.
                let mut preps = self.preps();
                if preps.get(thread.as_str()).is_some_and(left_behind) {
                    preps.remove(thread.as_str());
                }
            }
            SideEnd::Detach | SideEnd::Unload => self.cancel_prep(thread, "closed"),
        }
        // Route writes can roll back. Only a seated replacement invalidates the previous byte budget.
        if end != SideEnd::Route {
            self.clear_acp_handoff_overflow(thread);
        }
        self.warm_end(thread, end);
        if let Some(ended) = self.ended.get() {
            ended(thread, end);
        }
    }
    /// `hear` is told of every session end, once bound; the first binding stands.
    pub fn on_end(&self, hear: impl Fn(&ThreadId, SideEnd) + Send + Sync + 'static) {
        let _ = self.ended.set(Box::new(hear));
    }

    /// The one place the warm hears how a session's request ended: an unload keeps the chain and its touch; a detach ends
    /// the chain and keeps the touch for the restart re-arm; a rewrite, a route change and a tombstone end both.
    fn warm_end(&self, thread: &ThreadId, end: SideEnd) {
        let Some(warm) = self.warm.get() else { return };
        match end {
            SideEnd::Unload => {}
            SideEnd::Detach => warm.cancel(thread),
            SideEnd::Transcript | SideEnd::Route | SideEnd::Tombstone => warm.forget(thread),
        }
    }

    fn forget_if_current(&self, thread: &ThreadId, slot: &Slot) {
        let mut requests = self.requests();
        if requests.get(thread.as_str()).is_some_and(|current| Arc::ptr_eq(current, slot)) {
            requests.remove(thread.as_str());
        }
    }
}

#[async_trait]
pub trait NextMainRequest: Send + Sync {
    async fn next(&self, thread: &ThreadId) -> Option<SideMaterial>;
    /// Whether `thread` has a rebuildable request, answered without building one.
    async fn has_next(&self, thread: &ThreadId) -> bool;
    /// Compacts the idle session's committed history now, as `thread/compact/start` does.
    async fn compact(&self, _thread: &ThreadId) -> Result<(), String> {
        Err("this session cannot be compacted here".to_owned())
    }
    /// Why the thread's next turn sends no request of Mixdog's a question could fork, for a thread whose turns an
    /// agent outside the loop runs; `None` for every other thread.
    async fn outside_refusal(&self, _thread: &ThreadId) -> Option<String> {
        None
    }
}

/// What `/btw` answers on a session whose turns an agent outside the loop runs.
pub const SIDE_QUESTION_OUTSIDE_AGENT: &str = "/btw is not available on this model: an ACP agent keeps the conversation in its own session, and the protocol gives Mixdog no copy of it to ask a side question on without the question joining the conversation. Ask it as a message instead.";

pub(crate) struct ForkScope {
    name: String,
    provider: Arc<dyn ProviderAdapter>,
}

impl ForkScope {
    pub(crate) fn new(thread: &ThreadId, label: &str, provider: &Arc<dyn ProviderAdapter>) -> Self {
        Self { name: format!("{}#{label}:{}", thread.as_str(), uuid::Uuid::new_v4()), provider: provider.clone() }
    }

    pub(crate) fn apply(&self, request: &mut ModelRequest) {
        request.options.transport_scope = Some(self.name.clone());
    }
}

impl Drop for ForkScope {
    fn drop(&mut self) {
        self.provider.release_transport_scope(&self.name);
    }
}

/// The one cancel source of a thread's side question in flight, with the identity that lets its
/// own end leave a newer question's source alone.
type Runs = Arc<Mutex<HashMap<String, (u64, CancellationToken)>>>;

struct RunEnd {
    runs: Runs,
    thread: String,
    id: u64,
}

impl Drop for RunEnd {
    fn drop(&mut self) {
        let mut runs = self.runs.lock().unwrap_or_else(PoisonError::into_inner);
        if runs.get(&self.thread).is_some_and(|(id, _)| *id == self.id) {
            runs.remove(&self.thread);
        }
    }
}

/// The most tokens a background guess may send that the cache does not hold: the fork reads the last reply's fresh
/// input, its cache writes and its own output uncached.
const GUESS_MAX_UNCACHED_TOKENS: u64 = 10_000;

/// A background guess needs a reply before the last one to read the user from, and a cheap fork.
fn worth_a_guess(material: &SideMaterial, reply: Option<&ModelResponse>) -> bool {
    use mixdog_core_api::domain::provider::Role;
    let earlier_reply = mixdog_agent::kept_messages(&material.request).iter().any(|message| matches!(message.role, Role::Assistant));
    let Some(usage) = reply.map(|reply| &reply.usage) else { return earlier_reply };
    let fresh_input = if mixdog_ai::registry::accounted::adapter_input_excludes_cache(material.provider.as_ref()) {
        usage.input_tokens + usage.cache_write_tokens
    } else {
        usage.input_tokens.saturating_sub(usage.cache_read_tokens)
    };
    earlier_reply && fresh_input + usage.output_tokens <= GUESS_MAX_UNCACHED_TOKENS
}

/// The session's `SideQuestions`: the loop's saved request (or the one its next turn would send),
/// the question in flight and the fork's single provider call.
pub struct SideQuestionService {
    store: Arc<SideQuestionStore>,
    next: Arc<dyn NextMainRequest>,
    clock: Arc<dyn Clock>,
    runs: Runs,
    seq: AtomicU64,
}

impl SideQuestionService {
    pub fn new(store: Arc<SideQuestionStore>, next: Arc<dyn NextMainRequest>) -> Self {
        Self { store, next, clock: Arc::new(SystemClock), runs: Runs::default(), seq: AtomicU64::new(0) }
    }

    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    fn is_background_cache_warm(&self, saved: &SavedRequest) -> bool {
        if !saved.settled || saved.compacted {
            return false;
        }
        let lifetime = request_cache_lifetime(&saved.provider_name, saved.cache_strategy.as_ref(), saved.catalog_supports_prompt_caching);
        lifetime != CacheLifetime::Ms(0) && compaction_cache_warm(Some((lifetime, saved.sent_at)), self.clock.now_ms().max(0) as u64)
    }

    fn runs(&self) -> std::sync::MutexGuard<'_, HashMap<String, (u64, CancellationToken)>> {
        self.runs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Registers a new run of `thread` in `runs` as its one cancel source.
    fn start(&self, runs: &mut HashMap<String, (u64, CancellationToken)>, thread: &ThreadId) -> SideRun {
        let (id, cancel) = (self.seq.fetch_add(1, Ordering::Relaxed), CancellationToken::new());
        runs.insert(thread.as_str().to_owned(), (id, cancel.clone()));
        SideRun { cancel, end: Box::new(RunEnd { runs: self.runs.clone(), thread: thread.as_str().to_owned(), id }) }
    }
}

#[async_trait]
impl SideQuestions for SideQuestionService {
    async fn has_request(&self, thread: &ThreadId) -> bool {
        self.store.askable(thread).is_some() || self.next.has_next(thread).await
    }

    async fn refusal(&self, thread: &ThreadId) -> Option<String> {
        self.next.outside_refusal(thread).await
    }

    fn background_cache_eligible(&self, thread: &ThreadId) -> bool {
        self.store.askable_request(thread).is_some_and(|saved| self.is_background_cache_warm(&saved))
    }

    fn begin(&self, thread: &ThreadId) -> SideRun {
        self.cancel(thread);
        let (id, cancel) = (self.seq.fetch_add(1, Ordering::Relaxed), CancellationToken::new());
        self.runs().insert(thread.as_str().to_owned(), (id, cancel.clone()));
        SideRun { cancel, end: Box::new(RunEnd { runs: self.runs.clone(), thread: thread.as_str().to_owned(), id }) }
    }

    fn begin_free(&self, thread: &ThreadId) -> Option<SideRun> {
        let mut runs = self.runs();
        if runs.contains_key(thread.as_str()) {
            return None;
        }
        Some(self.start(&mut runs, thread))
    }

    fn cancel(&self, thread: &ThreadId) -> bool {
        let run = self.runs().remove(thread.as_str());
        run.map(|(_, cancel)| cancel.cancel()).is_some()
    }

    fn forget(&self, thread: &ThreadId, end: SideEnd) {
        self.store.end(thread, end);
        if matches!(end, SideEnd::Detach | SideEnd::Tombstone | SideEnd::Unload) {
            self.cancel(thread);
        }
    }

    async fn send_background(&self, thread: &ThreadId, prompt: &str, tool_stub: &str, cancel: &CancellationToken) -> Result<SideReply, SideFailure> {
        use mixdog_core_api::domain::cache_tail::{Purpose, TailRefusal};
        let Some(slot) = self.store.askable(thread) else {
            return Ok(SideReply { content: String::new(), tool_call: false });
        };
        let saved = lock(&slot).request.clone();
        if !self.is_background_cache_warm(&saved) {
            return Ok(SideReply { content: String::new(), tool_call: false });
        }
        let Some((material, reply)) = self.store.material(thread, &slot).await else {
            return Ok(SideReply { content: String::new(), tool_call: false });
        };
        if !worth_a_guess(&material, reply.as_ref()) {
            return Ok(SideReply { content: String::new(), tool_call: false });
        }
        let mut fork = forked_request_stubbed(&material.request, reply.as_ref(), prompt, tool_stub);
        fork.options.tail_purpose = Purpose::SideQuestion;
        let scope = ForkScope::new(thread, "side", &material.provider);
        scope.apply(&mut fork);
        match send_forked(&material.provider, fork, cancel).await {
            Ok(Some(response)) if !cancel.is_cancelled() => Ok(SideReply { content: response.content, tool_call: !response.tool_calls.is_empty() }),
            Ok(_) => Err(SideFailure::Aborted),
            Err(_) if cancel.is_cancelled() => Err(SideFailure::Aborted),
            Err(mut error) => match error.tail_refusal.take() {
                Some(TailRefusal::Stale | TailRefusal::Skip(_) | TailRefusal::Rebuild(_) | TailRefusal::Wait(_)) => {
                    Ok(SideReply { content: String::new(), tool_call: false })
                }
                Some(TailRefusal::Unjudged) | None => Err(SideFailure::Failed(error.into_message())),
            },
        }
    }

    async fn send(&self, thread: &ThreadId, prompt: &str, tool_stub: &str, idle: bool, cancel: &CancellationToken) -> Result<SideReply, SideFailure> {
        use mixdog_core_api::domain::cache_tail::TailRefusal;
        let (slot, mut material, mut reply) = match self.store.side_request(thread).await {
            Some((slot, material, reply)) => (Some(slot), material, reply),
            None => match self.next.next(thread).await {
                Some(next) => (None, next, None),
                None => return Err(SideFailure::Failed(SIDE_QUESTION_NO_REQUEST.to_owned())),
            },
        };
        // The fork goes out once, or once more on the history a rewrite left: the compaction this question ran on the idle
        // session, the rewrite another caller owned, or a rewrite after the saved request was taken.
        let mut rebuilt = false;
        // The rebuilt request is the compacted base's first write: this question compacted the idle session itself, or the
        // idle session's history was compacted already and not sent since.
        let mut compacted = false;
        loop {
            use mixdog_core_api::domain::cache_tail::Purpose;
            let mut fork = forked_request_stubbed(&material.request, reply.as_ref(), prompt, tool_stub);
            // Admitted on its own route like any attempt (the gate rides the request it forks, loaded from the session's
            // header when the request was rebuilt); the side conversation never enters the session's history.
            fork.options.tail_purpose = if compacted { Purpose::SideAfterCompaction } else { Purpose::SideQuestion };
            let gate = fork.options.tail_gate.clone();
            let scope = ForkScope::new(thread, "side", &material.provider);
            scope.apply(&mut fork);
            // The send is accounted by the provider itself (the registry's accounted provider writes the
            // fork's usage row under the session), as the main loop's sends are.
            let refusal = match send_forked(&material.provider, fork, cancel).await {
                Ok(Some(response)) if !cancel.is_cancelled() => {
                    return Ok(SideReply { content: response.content, tool_call: !response.tool_calls.is_empty() });
                }
                Ok(_) => return Err(SideFailure::Aborted),
                Err(_) if cancel.is_cancelled() => return Err(SideFailure::Aborted),
                Err(mut error) => match error.tail_refusal.take() {
                    Some(refusal) => (refusal, error.into_message()),
                    None => return Err(SideFailure::Failed(error.into_message())),
                },
            };
            let decline = |message: &str| {
                Err(SideFailure::Failed(format!(
                    "Not asked: {message}, and a side question would resend the whole transcript. Ask it after the next turn, which compacts or rewrites the transcript first."
                )))
            };
            if rebuilt {
                return decline(&refusal.1);
            }
            match refusal.0 {
                TailRefusal::Wait(ticket) => match gate {
                    Some(gate) => {
                        tokio::select! {
                            () = gate.0.wait_for(ticket) => {}
                            () = cancel.cancelled() => return Err(SideFailure::Aborted),
                        }
                    }
                    None => return decline(&refusal.1),
                },
                // The history was rewritten after this request was prepared: the question goes on the committed one.
                TailRefusal::Stale => {}
                // No send on record: the history is a compacted base nobody wrote yet. An idle session's committed history
                // is that base, so the question is asked on it as it is; nothing has expired, and nothing is compacted.
                TailRefusal::Skip(mixdog_core_api::domain::cache_tail::Cold::Unproven) if idle => compacted = true,
                // Expired: an idle session is compacted now and asked on the rebuilt history; a busy one is declined.
                TailRefusal::Skip(_) | TailRefusal::Rebuild(_) if idle => {
                    if let Err(message) = self.next.compact(thread).await {
                        return decline(&message);
                    }
                    compacted = true;
                }
                TailRefusal::Skip(_) | TailRefusal::Rebuild(_) => return decline(&refusal.1),
                // The owner of the transcript on another host could not be reached: nothing was sent.
                TailRefusal::Unjudged => return Err(SideFailure::Failed(refusal.1)),
            }
            rebuilt = true;
            if let Some(slot) = &slot {
                self.store.forget_if_current(thread, slot);
            }
            material = match self.next.next(thread).await {
                Some(next) => next,
                None => return Err(SideFailure::Failed(SIDE_QUESTION_NO_REQUEST.to_owned())),
            };
            reply = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use mixdog_agent::compact::summary_run::{RouteStep, SummaryCall, SummarySender};
    use mixdog_core_api::domain::keepalive::KeepaliveSchedule;
    use mixdog_core_api::domain::mock::{MockAttempt, MockProvider};
    use mixdog_core_api::domain::provider::{Content, Message, ModelStream, ProviderError, RequestOptions, Role, ToolCall, WireCodec};
    use mixdog_core_api::domain::retry::RetryPolicy;
    use mixdog_core_session::session::turn_ops::{SIDE_QUESTION_TOOL_STUB, ask_side_question};
    use mixdog_protocol::ProviderId;

    use super::*;

    #[test]
    fn a_bound_listener_hears_every_session_end() {
        let store = SideQuestionStore::new();
        let heard: Arc<Mutex<Vec<(String, SideEnd)>>> = Arc::default();
        let sink = heard.clone();
        store.on_end(move |thread, end| sink.lock().unwrap().push((thread.as_str().to_owned(), end)));
        store.end(&ThreadId::from("t"), SideEnd::Detach);
        assert_eq!(*heard.lock().unwrap(), [("t".to_owned(), SideEnd::Detach)]);
    }

    /// Records the requests it is sent, then answers from the mock script.
    struct Recording {
        inner: MockProvider,
        sent: Mutex<Vec<ModelRequest>>,
        released: Mutex<Vec<String>>,
    }
    impl Recording {
        fn new(script: impl IntoIterator<Item = MockAttempt>) -> Arc<Self> {
            Arc::new(Self { inner: MockProvider::new(script), sent: Mutex::default(), released: Mutex::default() })
        }
    }
    #[async_trait]
    impl ProviderAdapter for Recording {
        fn release_send(&self, _group: &str) {}
        fn id(&self) -> &ProviderId {
            self.inner.id()
        }
        fn codec(&self) -> &dyn WireCodec {
            self.inner.codec()
        }
        fn retry_policy(&self) -> &RetryPolicy {
            self.inner.retry_policy()
        }
        fn keepalive(&self) -> &KeepaliveSchedule {
            self.inner.keepalive()
        }
        async fn attempt(&self, request: Arc<ModelRequest>) -> Result<Box<dyn ModelStream>, ProviderError> {
            self.sent.lock().unwrap().push((*request).clone());
            self.inner.attempt(request).await
        }
        fn release_session(&self, session_id: &str) {
            self.released.lock().unwrap().push(session_id.to_owned());
        }
    }

    fn saved_model_request() -> ModelRequest {
        let options = RequestOptions { tool_choice: Some("auto".into()), ..RequestOptions::default() };
        ModelRequest { model: "mock-model".into(), messages: vec![Message::new(Role::User, Content::Text("hi".into()))], tools: Vec::new(), options }
    }

    fn material(provider: Arc<dyn ProviderAdapter>) -> SideMaterial {
        SideMaterial { request: Arc::new(saved_model_request()), provider }
    }

    /// A saved request past the conversation's first reply, which a background guess needs.
    fn conversation_material(provider: Arc<dyn ProviderAdapter>) -> SideMaterial {
        let mut request = saved_model_request();
        request.messages.extend([Message::new(Role::Assistant, Content::Text("hello".into())), Message::new(Role::User, Content::Text("fix it".into()))]);
        SideMaterial { request: Arc::new(request), provider }
    }

    /// A material whose provider has nothing scripted, for tests that only keep requests.
    fn idle_material() -> SideMaterial {
        material(Recording::new([]))
    }

    struct NoNext;
    #[async_trait]
    impl NextMainRequest for NoNext {
        async fn next(&self, _: &ThreadId) -> Option<SideMaterial> {
            None
        }
        async fn has_next(&self, _: &ThreadId) -> bool {
            false
        }
    }
    struct Rebuilt(Arc<Recording>);
    #[async_trait]
    impl NextMainRequest for Rebuilt {
        async fn next(&self, _: &ThreadId) -> Option<SideMaterial> {
            Some(material(self.0.clone()))
        }
        async fn has_next(&self, _: &ThreadId) -> bool {
            true
        }
    }
    /// A provider whose first attempt the cache owner refuses as cold; later attempts reach `inner`.
    struct ColdOnce {
        cold: std::sync::atomic::AtomicBool,
        inner: Arc<Recording>,
    }
    #[async_trait]
    impl ProviderAdapter for ColdOnce {
        fn release_send(&self, _group: &str) {}
        fn id(&self) -> &ProviderId {
            self.inner.id()
        }
        fn codec(&self) -> &dyn WireCodec {
            self.inner.codec()
        }
        fn retry_policy(&self) -> &RetryPolicy {
            self.inner.retry_policy()
        }
        fn keepalive(&self) -> &KeepaliveSchedule {
            self.inner.keepalive()
        }
        async fn attempt(&self, request: Arc<ModelRequest>) -> Result<Box<dyn ModelStream>, ProviderError> {
            if self.cold.swap(false, Ordering::SeqCst) {
                return Err(ProviderError::tail_refused(mixdog_core_api::domain::cache_tail::TailRefusal::Skip(
                    mixdog_core_api::domain::cache_tail::Cold::Expired,
                )));
            }
            self.inner.attempt(request).await
        }
    }
    /// The next request on `provider`, and a compaction that is recorded.
    struct Compacts(Arc<ColdOnce>, AtomicU64);
    #[async_trait]
    impl NextMainRequest for Compacts {
        async fn next(&self, _: &ThreadId) -> Option<SideMaterial> {
            Some(material(self.0.clone()))
        }
        async fn has_next(&self, _: &ThreadId) -> bool {
            true
        }
        async fn compact(&self, _: &ThreadId) -> Result<(), String> {
            self.1.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    /// A cold transcript: an idle session is compacted and then asked, on the rebuilt request; a busy one is declined
    /// with the reason and nothing is compacted or sent.
    #[tokio::test]
    async fn a_cold_side_question_compacts_an_idle_session_first_and_declines_on_a_busy_one() {
        let store = Arc::new(SideQuestionStore::new());
        let inner = Recording::new([MockAttempt::Body(b"t:answer\ndone\n".to_vec())]);
        let next = Arc::new(Compacts(Arc::new(ColdOnce { cold: true.into(), inner: inner.clone() }), AtomicU64::new(0)));
        let side = service(&store, next.clone());
        assert_eq!(ask_side_question(&side, &thread(), "x", true).await.unwrap(), "answer");
        assert_eq!((next.1.load(Ordering::SeqCst), inner.sent.lock().unwrap().len()), (1, 1), "compacted once, then asked once");

        let inner = Recording::new([]);
        let next = Arc::new(Compacts(Arc::new(ColdOnce { cold: true.into(), inner: inner.clone() }), AtomicU64::new(0)));
        let side = service(&store, next.clone());
        let declined = format!("{:?}", ask_side_question(&side, &thread(), "x", false).await.unwrap_err());
        assert!(declined.contains("Not asked: the transcript's prompt cache expired"), "{declined}");
        assert_eq!((next.1.load(Ordering::SeqCst), inner.sent.lock().unwrap().len()), (0, 0));
    }

    struct TestClock(std::sync::atomic::AtomicI64);
    impl TestClock {
        fn new(now_ms: i64) -> Arc<Self> {
            Arc::new(Self(std::sync::atomic::AtomicI64::new(now_ms)))
        }
        fn set(&self, now_ms: i64) {
            self.0.store(now_ms, Ordering::SeqCst);
        }
    }
    impl Clock for TestClock {
        fn now_ms(&self) -> i64 {
            self.0.load(Ordering::SeqCst)
        }
    }

    fn service_at(store: &Arc<SideQuestionStore>, next: Arc<dyn NextMainRequest>, clock: Arc<dyn Clock>) -> SideQuestionService {
        SideQuestionService::new(store.clone(), next).with_clock(clock)
    }

    /// A question the client asks on its own reaches the fork as written, an empty reply is the empty text and not words
    /// for the user, and a cold tail refusal returns empty without compacting or rebuilding the idle session.
    #[tokio::test]
    async fn a_background_question_is_sent_as_written_and_never_compacts_the_session() {
        use mixdog_core_session::session::turn_ops::ask_in_background;
        let store = Arc::new(SideQuestionStore::new());
        let provider = Recording::new([MockAttempt::Body(b"t: run the tests \ndone\n".to_vec()), MockAttempt::Body(b"done\n".to_vec())]);
        let capture = store.capture(&thread(), request(1_000), Arc::new(Tagged("a")), conversation_material(provider.clone()), false);
        store.settle(&capture, Some(ModelResponse::default()));
        let side = service_at(&store, Arc::new(NoNext), TestClock::new(10_000));
        assert_eq!(ask_in_background(&side, &thread(), "  guess the next message  ").await.unwrap(), "run the tests");
        assert_eq!(ask_in_background(&side, &thread(), "guess again").await.unwrap(), "");
        let asked = format!("{:?}", provider.sent.lock().unwrap()[0].messages.last().unwrap());
        assert!(asked.contains("guess the next message") && !asked.contains("side-question"), "{asked}");

        let cold_store = Arc::new(SideQuestionStore::new());
        let inner = Recording::new([]);
        let cold_provider = Arc::new(ColdOnce { cold: true.into(), inner: inner.clone() });
        let cold_capture = cold_store.capture(&thread(), request(1_000), Arc::new(Tagged("b")), conversation_material(cold_provider.clone()), false);
        cold_store.settle(&cold_capture, Some(ModelResponse::default()));
        let next = Arc::new(Compacts(cold_provider, AtomicU64::new(0)));
        let cold = service_at(&cold_store, next.clone(), TestClock::new(10_000));
        assert_eq!(ask_in_background(&cold, &thread(), "guess").await.unwrap(), "");
        assert!(!next.0.cold.load(Ordering::SeqCst), "the guess reached the provider, which refused the cold tail");
        assert_eq!((next.1.load(Ordering::SeqCst), inner.sent.lock().unwrap().len()), (0, 0));
    }

    /// A guess reads the user from a reply before the last one, and is not worth a fork that sends more than its limit of
    /// tokens the cache does not hold.
    #[tokio::test]
    async fn a_background_question_skips_a_first_reply_and_a_costly_uncached_fork() {
        use mixdog_core_api::domain::provider::Usage;
        use mixdog_core_session::session::turn_ops::ask_in_background;
        let provider = Recording::new([MockAttempt::Body(b"t:run the tests\ndone\n".to_vec())]);
        let ask = |material: SideMaterial, usage: Usage| {
            let store = Arc::new(SideQuestionStore::new());
            let capture = store.capture(&thread(), request(1_000), Arc::new(Tagged("a")), material, false);
            store.settle(&capture, Some(ModelResponse { usage, ..ModelResponse::default() }));
            async move { ask_in_background(&service_at(&store, Arc::new(NoNext), TestClock::new(10_000)), &thread(), "guess").await.unwrap() }
        };
        assert_eq!(ask(material(provider.clone()), Usage::default()).await, "", "the conversation's first reply");
        let costly = Usage { input_tokens: 20_000, cache_read_tokens: 12_000, output_tokens: 2_500, ..Usage::default() };
        assert_eq!(ask(conversation_material(provider.clone()), costly).await, "", "10,500 uncached tokens");
        assert!(provider.sent.lock().unwrap().is_empty(), "neither guess was sent");
        let cheap = Usage { input_tokens: 20_000, cache_read_tokens: 12_000, output_tokens: 2_000, ..Usage::default() };
        assert_eq!(ask(conversation_material(provider.clone()), cheap).await, "run the tests");
    }

    #[tokio::test]
    async fn a_background_question_is_skipped_when_saved_request_does_not_support_prompt_caching() {
        use mixdog_core_session::session::turn_ops::ask_in_background;
        let store = Arc::new(SideQuestionStore::new());
        let provider = Recording::new([MockAttempt::Body(b"t:should not run\ndone\n".to_vec())]);
        let uncached = SavedRequest { provider_name: "openrouter".into(), cache_strategy: None, catalog_supports_prompt_caching: false, ..request(1_000) };
        let capture = store.capture(&thread(), uncached, Arc::new(Tagged("a")), material(provider.clone()), false);
        store.settle(&capture, Some(ModelResponse::default()));
        let side = service_at(&store, Arc::new(NoNext), TestClock::new(10_000));
        assert!(!side.background_cache_eligible(&thread()));
        assert_eq!(ask_in_background(&side, &thread(), "guess the next message").await.unwrap(), "");
        assert!(provider.sent.lock().unwrap().is_empty(), "uncached saved request makes no provider attempt");
        assert!(!side.cancel(&thread()), "no side run was started");

        let tail_off =
            SavedRequest { cache_strategy: Some(serde_json::json!({ "messages": "none" })), catalog_supports_prompt_caching: true, ..request(2_000) };
        let capture = store.capture(&thread(), tail_off, Arc::new(Tagged("b")), material(provider.clone()), false);
        store.settle(&capture, Some(ModelResponse::default()));
        assert!(!side.background_cache_eligible(&thread()), "messages:none tail strategy is not cache-eligible");

        let unlisted_anthropic = SavedRequest { catalog_supports_prompt_caching: false, ..request(3_000) };
        let capture = store.capture(&thread(), unlisted_anthropic, Arc::new(Tagged("c")), material(provider), false);
        store.settle(&capture, Some(ModelResponse::default()));
        assert!(side.background_cache_eligible(&thread()), "active Anthropic tail strategy stays eligible even if catalog flag is false");
    }

    #[tokio::test]
    async fn a_background_question_requires_a_settled_uncompacted_warm_snapshot_without_rebuilding() {
        use mixdog_core_session::session::turn_ops::ask_in_background;

        struct CountedNext {
            provider: Arc<Recording>,
            next_calls: AtomicU64,
            has_next_calls: AtomicU64,
        }
        #[async_trait]
        impl NextMainRequest for CountedNext {
            async fn next(&self, _: &ThreadId) -> Option<SideMaterial> {
                self.next_calls.fetch_add(1, Ordering::SeqCst);
                Some(material(self.provider.clone()))
            }
            async fn has_next(&self, _: &ThreadId) -> bool {
                self.has_next_calls.fetch_add(1, Ordering::SeqCst);
                true
            }
        }

        let store = Arc::new(SideQuestionStore::new());
        let clock = TestClock::new(10_000);
        let rebuild_provider = Recording::new([MockAttempt::Body(b"t:rebuilt\ndone\n".to_vec())]);
        let next = Arc::new(CountedNext { provider: rebuild_provider.clone(), next_calls: AtomicU64::new(0), has_next_calls: AtomicU64::new(0) });
        let side = service_at(&store, next.clone(), clock.clone());

        assert!(!side.background_cache_eligible(&thread()));
        assert_eq!(ask_in_background(&side, &thread(), "guess").await.unwrap(), "");
        let direct = side.send_background(&thread(), "guess", SIDE_QUESTION_TOOL_STUB, &CancellationToken::new()).await.unwrap();
        assert!(direct.content.is_empty() && !direct.tool_call);
        assert_eq!((next.next_calls.load(Ordering::SeqCst), next.has_next_calls.load(Ordering::SeqCst)), (0, 0));
        assert!(rebuild_provider.sent.lock().unwrap().is_empty());

        assert_eq!(ask_side_question(&side, &thread(), "where?", true).await.unwrap(), "rebuilt");
        assert_eq!(next.next_calls.load(Ordering::SeqCst), 1);
        assert_eq!(rebuild_provider.sent.lock().unwrap().len(), 1);

        let snapshot_provider = Recording::new([MockAttempt::Body(b"t:run tests\ndone\n".to_vec())]);
        let capture = store.capture(&thread(), request(1_000), Arc::new(Tagged("a")), conversation_material(snapshot_provider.clone()), false);
        assert!(!side.background_cache_eligible(&thread()));
        assert_eq!(ask_in_background(&side, &thread(), "guess").await.unwrap(), "");
        let direct = side.send_background(&thread(), "guess", SIDE_QUESTION_TOOL_STUB, &CancellationToken::new()).await.unwrap();
        assert!(direct.content.is_empty() && !direct.tool_call);
        assert!(snapshot_provider.sent.lock().unwrap().is_empty());
        assert_eq!(next.next_calls.load(Ordering::SeqCst), 1);

        store.settle(&capture, Some(ModelResponse::default()));
        assert!(side.background_cache_eligible(&thread()));
        assert_eq!(ask_in_background(&side, &thread(), "guess").await.unwrap(), "run tests");
        assert_eq!(snapshot_provider.sent.lock().unwrap().len(), 1);
        assert_eq!(next.next_calls.load(Ordering::SeqCst), 1);

        clock.set(1_000 + 270_000);
        assert!(!side.background_cache_eligible(&thread()));
        assert_eq!(ask_in_background(&side, &thread(), "guess").await.unwrap(), "");
        let direct = side.send_background(&thread(), "guess", SIDE_QUESTION_TOOL_STUB, &CancellationToken::new()).await.unwrap();
        assert!(direct.content.is_empty() && !direct.tool_call);
        assert_eq!(snapshot_provider.sent.lock().unwrap().len(), 1);
        assert_eq!(next.next_calls.load(Ordering::SeqCst), 1);

        clock.set(10_000);
        store.retire_compaction_fork(&thread());
        assert!(!side.background_cache_eligible(&thread()));
        assert_eq!(ask_in_background(&side, &thread(), "guess").await.unwrap(), "");
        let direct = side.send_background(&thread(), "guess", SIDE_QUESTION_TOOL_STUB, &CancellationToken::new()).await.unwrap();
        assert!(direct.content.is_empty() && !direct.tool_call);
        assert_eq!(snapshot_provider.sent.lock().unwrap().len(), 1);
        assert_eq!(next.next_calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_side_question_retry_keeps_the_request_that_settled_while_it_waited() {
        use tokio::sync::oneshot;

        struct Rebuild {
            provider: Arc<Recording>,
            pause: Mutex<Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>>,
        }
        #[async_trait]
        impl NextMainRequest for Rebuild {
            async fn next(&self, _: &ThreadId) -> Option<SideMaterial> {
                Some(material(self.provider.clone()))
            }

            async fn has_next(&self, _: &ThreadId) -> bool {
                true
            }

            async fn compact(&self, _: &ThreadId) -> Result<(), String> {
                let (started, done) = self.pause.lock().unwrap().take().unwrap();
                started.send(()).unwrap();
                done.await.unwrap();
                Ok(())
            }
        }

        let store = Arc::new(SideQuestionStore::new());
        let thread = thread();
        let cold = Arc::new(ColdOnce { cold: true.into(), inner: Recording::new([]) });
        let first = store.capture(&thread, request(1), Arc::new(Tagged("first")), material(cold), false);
        store.settle(&first, Some(ModelResponse::default()));
        let (started, waiting) = oneshot::channel();
        let (resume, done) = oneshot::channel();
        let rebuilt = Recording::new([MockAttempt::Body(b"t:answer from rebuilt history\ndone\n".to_vec())]);
        let side = service(&store, Arc::new(Rebuild { provider: rebuilt, pause: Mutex::new(Some((started, done))) }));

        let (answer, ()) = tokio::join!(ask_side_question(&side, &thread, "x", true), async {
            waiting.await.unwrap();
            let newer = store.capture(&thread, request(2), Arc::new(Tagged("newer")), idle_material(), false);
            store.settle(&newer, Some(ModelResponse::default()));
            resume.send(()).unwrap();
        });

        assert_eq!(answer.unwrap(), "answer from rebuilt history");
        let (saved, _) = store.compaction_fork(&thread).expect("the next fold can still fork the newer request");
        assert_eq!(saved.sent_at, 2);
    }

    fn service(store: &Arc<SideQuestionStore>, next: Arc<dyn NextMainRequest>) -> SideQuestionService {
        SideQuestionService::new(store.clone(), next)
    }

    /// `askSideQuestion` over a saved request: the fork is the saved messages, the settled reply
    /// with a side-question stub per tool call, then the prompt, on a transport scope of its own.
    #[tokio::test]
    async fn a_side_question_forks_the_saved_request() {
        let store = Arc::new(SideQuestionStore::new());
        let provider = Recording::new([MockAttempt::Body(b"t:  in parser.rs \nu:10,5\ndone\n".to_vec())]);
        let capture = store.capture(&thread(), request(1), Arc::new(Tagged("a")), material(provider.clone()), false);
        let reply = ModelResponse {
            tool_calls: vec![
                ToolCall { id: "c1".into(), name: "Read".into(), arguments: serde_json::json!({}), native_type: None },
                ToolCall { id: "c2".into(), name: "Grep".into(), arguments: serde_json::json!({}), native_type: None },
            ],
            ..ModelResponse::default()
        };
        store.settle(&capture, Some(reply));
        let side = service(&store, Arc::new(NoNext));

        let answer = ask_side_question(&side, &thread(), "  where?  ", true).await.unwrap();
        assert_eq!(answer, "in parser.rs");

        let sent = provider.sent.lock().unwrap();
        let fork = &sent[0];
        let roles: Vec<Role> = fork.messages.iter().map(|m| m.role).collect();
        assert_eq!(roles, [Role::User, Role::Assistant, Role::Tool, Role::Tool, Role::User]);
        assert_eq!((fork.messages[2].tool_call_id.as_deref(), fork.messages[3].tool_call_id.as_deref()), (Some("c1"), Some("c2")));
        assert!(format!("{:?}", fork.messages[2]).contains(SIDE_QUESTION_TOOL_STUB));
        assert!(format!("{:?}", fork.messages[4]).contains("where?\\n</side-question>"));
        assert!(fork.options.transport_scope.as_deref().is_some_and(|scope| scope.starts_with("sess_a#side:")));
        assert_eq!(fork.options.shared_cache_prefix_count, Some(1));
        assert_eq!(fork.options.tool_choice, None, "a forced choice does not carry over");
    }

    /// Each fork runs in a scope of its own, released once it ends: two answered forks and a cancelled one
    /// share no scope, and every scope they sent under is released.
    #[tokio::test]
    async fn every_fork_has_its_own_transport_scope_released_when_it_ends() {
        let store = Arc::new(SideQuestionStore::new());
        let provider = Recording::new([MockAttempt::Body(b"t:one\ndone\n".to_vec()), MockAttempt::Body(b"t:two\ndone\n".to_vec())]);
        store.capture(&thread(), request(1), Arc::new(Tagged("a")), material(provider.clone()), false);
        let side = service(&store, Arc::new(NoNext));
        assert_eq!(ask_side_question(&side, &thread(), "first", true).await.unwrap(), "one");
        assert_eq!(ask_side_question(&side, &thread(), "second", true).await.unwrap(), "two");
        let run = side.begin(&thread());
        run.cancel.cancel();
        assert!(matches!(side.send(&thread(), "q", "stub", true, &run.cancel).await, Err(SideFailure::Aborted)));

        let sent = provider.sent.lock().unwrap();
        let scopes: Vec<String> = sent.iter().map(|r| r.options.transport_scope.clone().unwrap()).collect();
        assert_eq!(scopes.len(), 2, "the cancelled fork never reached the provider");
        assert!(scopes[0] != scopes[1] && scopes.iter().all(|s| s.starts_with("sess_a#side:")), "{scopes:?}");
        let released = provider.released.lock().unwrap();
        assert_eq!(released.len(), 3, "the cancelled fork's scope is released too");
        assert_eq!(released[..2], scopes[..]);
    }

    /// A session with no saved request forks the request its next turn would send; with neither it
    /// has none.
    #[tokio::test]
    async fn a_session_without_a_saved_request_forks_its_next_main_request() {
        let store = Arc::new(SideQuestionStore::new());
        let none = service(&store, Arc::new(NoNext));
        assert!(!none.has_request(&thread()).await);
        let err = ask_side_question(&none, &thread(), "x", true).await.unwrap_err();
        assert!(format!("{err:?}").contains("Send a message first, then try /btw."));

        let provider = Recording::new([MockAttempt::Body(b"t:answer\ndone\n".to_vec())]);
        let rebuilt = service(&store, Arc::new(Rebuilt(provider.clone())));
        assert!(rebuilt.has_request(&thread()).await);
        assert_eq!(ask_side_question(&rebuilt, &thread(), "x", true).await.unwrap(), "answer");
        assert_eq!(provider.sent.lock().unwrap()[0].messages.len(), 2, "the transcript, then the prompt: no reply to append");
        assert!(store.saved_request(&thread()).is_none(), "a rebuilt request is not kept");
    }

    /// The next turn of a session on an agent outside the loop sends no request of Mixdog's.
    struct OutsideAgent(Arc<Recording>);
    #[async_trait]
    impl NextMainRequest for OutsideAgent {
        async fn next(&self, _: &ThreadId) -> Option<SideMaterial> {
            Some(material(self.0.clone()))
        }
        async fn has_next(&self, _: &ThreadId) -> bool {
            true
        }
        async fn outside_refusal(&self, _: &ThreadId) -> Option<String> {
            Some(SIDE_QUESTION_OUTSIDE_AGENT.to_owned())
        }
    }

    /// A session whose turns an agent outside the loop runs refuses a side question in so many words, and asks
    /// nothing of any provider: not "send a message first", which no message would cure.
    #[tokio::test]
    async fn a_session_on_an_outside_agent_refuses_a_side_question_with_its_reason() {
        let provider = Recording::new([MockAttempt::Body(b"t:answer\ndone\n".to_vec())]);
        let side = service(&Arc::new(SideQuestionStore::new()), Arc::new(OutsideAgent(provider.clone())));
        let refused = ask_side_question(&side, &thread(), "x", true).await.unwrap_err();
        assert!(format!("{refused:?}").contains(SIDE_QUESTION_OUTSIDE_AGENT), "{refused:?}");
        assert!(provider.sent.lock().unwrap().is_empty());
    }

    /// One cancel source per thread: a new begin cancels the old, a cancel reports whether a run was
    /// in flight, and an ended run leaves nothing to cancel.
    #[test]
    fn one_side_question_runs_per_thread_and_cancel_reports_it() {
        let side = service(&Arc::new(SideQuestionStore::new()), Arc::new(NoNext));
        assert!(!side.cancel(&thread()));
        let first = side.begin(&thread());
        let second = side.begin(&thread());
        assert!(first.cancel.is_cancelled() && !second.cancel.is_cancelled());
        drop(first);
        assert!(side.cancel(&thread()) && second.cancel.is_cancelled(), "the old run's end left the newer source");
        assert!(!side.cancel(&thread()));
        drop(side.begin(&thread()));
        assert!(!side.cancel(&thread()), "an ended run is not in flight");
        assert!(!side.begin(&ThreadId::from("sess_b".to_owned())).cancel.is_cancelled());
    }

    #[tokio::test]
    async fn a_cancelled_question_rejects_with_nodes_canceled_text() {
        let store = Arc::new(SideQuestionStore::new());
        store.capture(&thread(), request(1), Arc::new(Tagged("a")), material(Recording::new([])), false);
        let side = service(&store, Arc::new(NoNext));
        let run = side.begin(&thread());
        run.cancel.cancel();
        let sent = side.send(&thread(), "q", "stub", true, &run.cancel).await;
        assert!(matches!(sent, Err(SideFailure::Aborted)));
    }
    struct Tagged(&'static str);
    #[async_trait]
    impl ForkSender for Tagged {
        async fn send(&self, _: &SummaryRoute, _: bool) -> Result<SummaryResponse, SummaryFailure> {
            Err(SummaryFailure::Failed(self.0.to_owned()))
        }
    }

    fn request(sent_at: u64) -> SavedRequest {
        SavedRequest {
            provider_name: "anthropic".into(),
            model: "m".into(),
            cache_strategy: Some(serde_json::json!({ "messages": "5m" })),
            catalog_supports_prompt_caching: true,
            sent_at,
            settled: true,
            compacted: true,
            prompt_tokens: 10,
            shared_prefix_messages: 2,
        }
    }

    fn thread() -> ThreadId {
        ThreadId::from("sess_a".to_owned())
    }

    struct Quiet;
    #[async_trait]
    impl SummarySender for Quiet {
        async fn send(&self, _: &str, _: &str, _: &SummaryCall) -> Result<SummaryResponse, SummaryFailure> {
            unreachable!("the fork sender is the one under test")
        }
    }

    fn route() -> SummaryRoute {
        SummaryRoute {
            step: RouteStep::Session,
            provider_name: String::new(),
            model: String::new(),
            context_window: 0,
            model_window: 0,
            calibration: 1.0,
            fast: false,
            effort: None,
            sender: Arc::new(Quiet),
        }
    }

    async fn tag(store: &SideQuestionStore) -> String {
        match store.fork_sender(&thread()).send(&route(), false).await {
            Err(SummaryFailure::Failed(tag)) => tag,
            _ => unreachable!(),
        }
    }

    /// A compaction fork of a request a compaction retired since is refused before it is sent: the route is still unasked.
    #[tokio::test]
    async fn a_compaction_fork_of_a_retired_request_is_refused_before_it_is_sent() {
        let store = Arc::new(SideQuestionStore::new());
        let lead = store.capture(&thread(), request(1), Arc::new(Tagged("sent")), idle_material(), false);
        store.settle(&lead, Some(ModelResponse::default()));
        let (_, fork) = store.compaction_fork(&thread()).expect("the settled request is forkable");
        store.retire_compaction_fork(&thread());
        assert!(matches!(fork.send(&route(), false).await, Err(SummaryFailure::NotSent)));
    }

    /// `side-question-store.mjs` run in Node on these steps: a request is the session's once sent,
    /// forkable once its reply settles, and a failed send puts the previous one back.
    #[tokio::test]
    async fn a_request_is_kept_unsettled_settles_and_a_failed_send_restores_the_previous() {
        let store = SideQuestionStore::new();
        assert_eq!(store.saved_request(&thread()), None);
        assert_eq!(tag(&store).await, "no saved request to fork");

        let first = store.capture(&thread(), request(1), Arc::new(Tagged("first")), idle_material(), false);
        let kept = store.saved_request(&thread()).unwrap();
        assert!(!kept.settled && !kept.compacted, "a capture starts unsettled and uncompacted");
        store.settle(&first, Some(ModelResponse::default()));
        assert!(store.saved_request(&thread()).unwrap().settled);

        let second = store.capture(&thread(), request(2), Arc::new(Tagged("second")), idle_material(), false);
        assert_eq!(store.saved_request(&thread()).unwrap().sent_at, 2);
        assert_eq!(tag(&store).await, "second");
        store.discard(second);
        assert_eq!(store.saved_request(&thread()).unwrap().sent_at, 1);
        assert!(store.saved_request(&thread()).unwrap().settled, "the restored request is the settled one");
        assert_eq!(tag(&store).await, "first");

        let lone = SideQuestionStore::new();
        let only = lone.capture(&thread(), request(3), Arc::new(Tagged("only")), idle_material(), false);
        lone.discard(only);
        assert_eq!(lone.saved_request(&thread()), None);
    }

    /// A background summary forks the request settled when it was decided on, though the loop has sent the next tool
    /// round since; a compaction at the trigger forks only the latest, settled one.
    #[tokio::test]
    async fn a_background_summary_forks_the_request_it_was_decided_on() {
        let store = Arc::new(SideQuestionStore::new());
        let first = store.capture(&thread(), request(1), Arc::new(Tagged("first")), idle_material(), false);
        store.settle(&first, Some(ModelResponse::default()));
        let (pinned, sender) = store.prep_fork(&thread()).expect("the settled request");
        store.capture(&thread(), request(2), Arc::new(Tagged("second")), idle_material(), false);
        assert_eq!(pinned.sent_at, 1);
        let route = SummaryRoute {
            step: RouteStep::Session,
            provider_name: String::new(),
            model: String::new(),
            context_window: 0,
            model_window: 0,
            calibration: 1.0,
            fast: false,
            effort: None,
            sender: Arc::new(Quiet),
        };
        assert!(matches!(sender.send(&route, false).await, Err(SummaryFailure::Failed(tag)) if tag == "first"));
        assert!(store.compaction_fork(&thread()).is_none(), "the trigger's fork waits for the newer request to settle");
    }

    /// A thread at rest with nothing said, as its idle summary is asked for.
    fn at_rest(thread: &ThreadId) -> mixdog_agent::compact::prep::SwapPoint<'_> {
        mixdog_agent::compact::prep::SwapPoint {
            session: thread.as_str(),
            messages: &[],
            provider: "p",
            model: "m",
            limits: mixdog_agent::compact::prep::PrepLimits { trigger_tokens: 100_000, budget_tokens: 10_000, verbatim_tokens: 10_000, token_calibration: 1.0 },
            tail_tokens: &|_| 0,
        }
    }

    /// An unloaded thread's background summary is stopped; at the session's close what it spent goes to the ledger
    /// recorder and the thread's summary is let go.
    #[tokio::test]
    async fn a_closed_threads_summary_spend_goes_to_the_ledger_at_the_close() {
        use mixdog_agent::compact::compactor::Handoff;
        use mixdog_core_api::domain::provider::Usage;
        let store = SideQuestionStore::new();
        let prep = store.summary_prep(&thread());
        let usage = Usage { input_tokens: 10, output_tokens: 2, ..Usage::default() };
        let written = Handoff { text: "s".into(), usage: Some(usage.clone()), input_excludes_cache: false, summary_ms: 1.0, route: None };
        assert!(prep.idle(&at_rest(&thread()), Ok(()), &|| true, move |_| Box::pin(async move { Ok(written) })));
        while !prep.unbilled() {
            tokio::task::yield_now().await;
        }
        store.end(&thread(), SideEnd::Unload);
        assert!(Arc::ptr_eq(&store.summary_prep(&thread()), &prep), "stopped, its spend still held");
        let recorded: Arc<Mutex<Vec<Usage>>> = Arc::default();
        let into = recorded.clone();
        store.close_prep(&thread(), Box::new(move |spends| into.lock().unwrap().extend(spends.into_iter().map(|spend| spend.usage))));
        assert_eq!(recorded.lock().unwrap().as_slice(), [usage], "recorded at the close");
        assert!(!prep.unbilled(), "nothing waits for a next run");
        assert!(!Arc::ptr_eq(&store.summary_prep(&thread()), &prep), "the closed thread's summary is let go");
    }

    /// A bot's resting chat keeps the summary written ahead across its unload, its spend recorded at the close, until the
    /// bots' switch goes off; a chat closed or deleted for good keeps none.
    #[tokio::test]
    async fn a_bot_chats_idle_summary_outlives_its_unload_until_the_switch_goes_off() {
        use mixdog_agent::compact::compactor::Handoff;
        use mixdog_core_api::domain::provider::Usage;
        let home = ThreadId::from("sess_home_helper");
        let store = SideQuestionStore::new();
        let recorded: Arc<Mutex<usize>> = Arc::default();
        let close = || {
            let into = recorded.clone();
            store.close_prep(&home, Box::new(move |spends| *into.lock().unwrap() += spends.len()));
        };
        let write = || {
            let written = Handoff {
                text: "s".into(),
                usage: Some(Usage { output_tokens: 2, ..Usage::default() }),
                input_excludes_cache: false,
                summary_ms: 1.0,
                route: None,
            };
            assert!(store.summary_prep(&home).idle(&at_rest(&home), Ok(()), &|| true, move |_| Box::pin(async move { Ok(written) })));
        };
        let written = async || {
            write();
            while !store.summary_prep(&home).unbilled() {
                tokio::task::yield_now().await;
            }
        };
        let known = || store.preps.lock().unwrap().contains_key(home.as_str());
        written().await;
        store.end(&home, SideEnd::Unload);
        close();
        assert!(store.summary_prep(&home).holds(), "it waits for the next message");
        assert_eq!(*recorded.lock().unwrap(), 1, "its spend does not");
        store.drop_bot_idle_preps();
        assert!(!known(), "switched off, an unloaded chat leaves nothing behind");

        written().await;
        store.drop_bot_idle_preps();
        assert!(!store.summary_prep(&home).holds() && store.summary_prep(&home).unbilled(), "a loaded chat still owes its spend");
        close();
        assert!(!known());
        assert_eq!(*recorded.lock().unwrap(), 2);

        written().await;
        store.end(&home, SideEnd::Unload);
        close();
        store.end(&home, SideEnd::Tombstone);
        assert!(!known(), "an unloaded chat deleted leaves nothing behind");

        written().await;
        store.end(&home, SideEnd::Tombstone);
        assert!(known(), "a loaded one's spend goes at its close");
        close();
        assert!(!known(), "a deleted chat");
        assert_eq!(*recorded.lock().unwrap(), 4);
    }

    #[tokio::test]
    async fn a_settle_without_an_answer_keeps_the_request_unforkable() {
        let store = SideQuestionStore::new();
        let sent = store.capture(&thread(), request(1), Arc::new(Tagged("a")), idle_material(), false);
        store.settle(&sent, None);
        assert!(!store.saved_request(&thread()).unwrap().settled);
    }

    #[tokio::test]
    async fn a_discard_of_a_superseded_capture_leaves_the_newer_request() {
        let store = SideQuestionStore::new();
        let old = store.capture(&thread(), request(1), Arc::new(Tagged("old")), idle_material(), false);
        store.capture(&thread(), request(2), Arc::new(Tagged("new")), idle_material(), false);
        store.discard(old);
        assert_eq!(store.saved_request(&thread()).unwrap().sent_at, 2);
    }

    /// `side-question-store.mjs` run in Node on capture A, capture B, settle A, discard B: the settle
    /// reaches A though B displaced it, and the discard puts A back with its response.
    #[tokio::test]
    async fn a_settle_of_a_displaced_capture_reaches_it_and_a_discard_restores_it_settled() {
        let store = SideQuestionStore::new();
        let first = store.capture(&thread(), request(1), Arc::new(Tagged("a")), idle_material(), false);
        let second = store.capture(&thread(), request(2), Arc::new(Tagged("b")), idle_material(), false);
        store.settle(&first, Some(ModelResponse::default()));
        let current = store.saved_request(&thread()).unwrap();
        assert!(current.sent_at == 2 && !current.settled, "the displaced settle leaves the current request alone");
        store.discard(second);
        let restored = store.saved_request(&thread()).unwrap();
        assert_eq!((restored.sent_at, restored.settled), (1, true), "A comes back forkable");
        assert_eq!(tag(&store).await, "a");
    }

    #[test]
    fn a_compaction_or_clear_retires_the_fork() {
        let store = SideQuestionStore::new();
        let lead = store.capture(&thread(), request(2), Arc::new(Tagged("l")), idle_material(), false);
        store.settle(&lead, Some(ModelResponse::default()));
        store.retire_compaction_fork(&thread());
        let retired = store.saved_request(&thread()).unwrap();
        assert!(retired.settled && retired.compacted, "settled, but a compaction rewrote the transcript since");
        store.end(&thread(), SideEnd::Transcript);
        assert_eq!(store.saved_request(&thread()), None);
    }

    /// An idle Lead session's summary starts a twentieth of the lifetime before its last real request's cache stops
    /// counting as warm (1 h: 54 min less 3 min); never for a cache that does not expire, an unsettled request, or an
    /// agent's session.
    #[test]
    fn an_idle_sessions_summary_starts_before_its_cache_stops_counting_as_warm() {
        let one_hour = SavedRequest { cache_strategy: Some(serde_json::json!({ "messages": "1h" })), ..request(1_000) };
        let store = SideQuestionStore::new();
        let lead = store.capture(&thread(), one_hour.clone(), Arc::new(Tagged("l")), idle_material(), false);
        assert_eq!(store.idle_prep_at(&thread()), None, "not settled yet");
        store.settle(&lead, Some(ModelResponse::default()));
        assert_eq!(store.idle_prep_at(&thread()), Some(1_000 + 54 * 60_000 - 3 * 60_000));

        let five = store.capture(&thread(), request(1_000), Arc::new(Tagged("l")), idle_material(), false);
        store.settle(&five, Some(ModelResponse::default()));
        assert_eq!(store.idle_prep_at(&thread()), Some(1_000 + 270_000 - 30_000), "5 m: warm for 4.5 min, at least 30 s ahead");

        let unlimited =
            store.capture(&thread(), SavedRequest { provider_name: "openai-oauth".into(), ..one_hour.clone() }, Arc::new(Tagged("l")), idle_material(), false);
        store.settle(&unlimited, Some(ModelResponse::default()));
        assert_eq!(store.idle_prep_at(&thread()), None, "a cache that never expires");

        let agent = store.capture(&thread(), one_hour, Arc::new(Tagged("a")), idle_material(), true);
        store.settle(&agent, Some(ModelResponse::default()));
        assert_eq!(store.idle_prep_at(&thread()), None, "an idle agent's session gets no summary");
    }

    /// An agent-owned session's send is kept for its compaction fork (a failed send puts the previous one back, a close or
    /// an unload lets it go), while no side question sees it: `/btw` stays a Lead command.
    #[tokio::test]
    async fn an_agent_sessions_request_is_kept_for_its_compaction_fork_only() {
        use mixdog_core_session::session::turn_ops::ask_in_background;
        let store = Arc::new(SideQuestionStore::new());
        let provider = Recording::new([]);
        let first = store.capture(&thread(), request(1), Arc::new(Tagged("a")), material(provider.clone()), true);
        assert!(store.compaction_fork(&thread()).is_none(), "an unsettled request is not forked");
        store.settle(&first, Some(ModelResponse::default()));
        let (saved, _) = store.compaction_fork(&thread()).expect("the agent's settled request is forkable");
        assert_eq!(saved.sent_at, 1);
        assert_eq!(tag(&store).await, "a", "the fork goes out on the agent's own request");

        let failed = store.capture(&thread(), request(2), Arc::new(Tagged("b")), material(provider.clone()), true);
        store.discard(failed);
        assert_eq!(store.compaction_fork(&thread()).map(|(saved, _)| saved.sent_at), Some(1), "a failed send restores the previous");

        let side = service_at(&store, Arc::new(NoNext), TestClock::new(10));
        assert!(!side.has_request(&thread()).await, "no side question forks an agent's request");
        assert!(!side.background_cache_eligible(&thread()));
        assert_eq!(ask_in_background(&side, &thread(), "guess").await.unwrap(), "");
        let asked = format!("{:?}", ask_side_question(&side, &thread(), "x", true).await.unwrap_err());
        assert!(asked.contains(SIDE_QUESTION_NO_REQUEST), "{asked}");
        assert!(provider.sent.lock().unwrap().is_empty(), "nothing was sent for a side question");

        store.end(&thread(), SideEnd::Detach);
        assert_eq!(store.saved_request(&thread()), None, "the agent's close lets it go");
        let again = store.capture(&thread(), request(3), Arc::new(Tagged("c")), idle_material(), true);
        store.settle(&again, Some(ModelResponse::default()));
        store.end(&thread(), SideEnd::Unload);
        assert_eq!(store.saved_request(&thread()), None, "the agent's unload lets it go");
    }

    /// Smart summaries fork an agent-owned session's request while its cache is warm, and go to the routes' own requests once
    /// it is cold; a warm of the same prefix by the session's chain keeps it warm.
    #[test]
    fn a_warm_agent_session_forks_its_compaction_and_a_cold_one_falls_back() {
        use mixdog_agent::compact::summary_run::{ForkSource, SummaryMode, plan};

        use super::super::summary_routes::SessionFork;

        struct Touched(u64);
        impl SendWarmth for Touched {
            fn sending(&self, _: &ThreadId, _: &str, _: &SideMaterial, _: u64) {}
            fn settled(&self, _: &ThreadId, _: &str, _: &SideMaterial, _: u64, _: &ModelResponse) {}
            fn forget(&self, _: &ThreadId) {}
            fn cancel(&self, _: &ThreadId) {}
            fn touched_at(&self, _: &ThreadId, provider_name: &str, model: &str, account_id: &str) -> Option<u64> {
                (provider_name == "anthropic" && model == "m" && account_id == "acct-a").then_some(self.0)
            }
        }

        let fork_at = |store: &Arc<SideQuestionStore>, now: i64| {
            let (saved, sender) = store.compaction_fork(&thread()).expect("forkable");
            SessionFork::new(Some(saved), TestClock::new(now), sender)
        };
        let store = Arc::new(SideQuestionStore::new());
        let agent = store.capture(&thread(), request(1_000), Arc::new(Tagged("a")), idle_material(), true);
        store.settle(&agent, Some(ModelResponse::default()));
        // `request` writes its tail at 5m: warm until 30 s before the lifetime ends.
        let warm = fork_at(&store, 1_000 + 200_000);
        assert!(warm.warm() && warm.request().is_some());
        assert!(plan(SummaryMode::Smart, warm.warm()).fork_first, "a warm agent session forks first");
        let cold = fork_at(&store, 1_000 + 280_000);
        assert!(!cold.warm());
        assert!(!plan(SummaryMode::Smart, cold.warm()).fork_first, "a cold one goes to the summary routes");

        let served_by = |account: &str| ModelResponse {
            account_routing: Some(mixdog_core_api::domain::provider::AccountRouting {
                provider: "anthropic".into(),
                account_id: account.into(),
                session_account_id: None,
            }),
            ..ModelResponse::default()
        };
        let touched = Arc::new(SideQuestionStore::new());
        touched.bind_warm(Arc::new(Touched(250_000)));
        let agent = touched.capture(&thread(), request(1_000), Arc::new(Tagged("a")), idle_material(), true);
        touched.settle(&agent, Some(served_by("acct-a")));
        assert!(fork_at(&touched, 1_000 + 280_000).warm(), "the chain's warm read the prefix since");

        let elsewhere = touched.capture(&thread(), request(1_000), Arc::new(Tagged("b")), idle_material(), true);
        touched.settle(&elsewhere, Some(served_by("acct-b")));
        assert!(!fork_at(&touched, 1_000 + 280_000).warm(), "a warm read on another account leaves this request's cache cold");
    }

    #[tokio::test]
    async fn a_resting_session_releases_its_cached_request_and_rebuilds_from_history() {
        struct RecordWarm {
            forgotten: Mutex<Vec<String>>,
            cancelled: Mutex<Vec<String>>,
        }
        impl SendWarmth for RecordWarm {
            fn sending(&self, _: &ThreadId, _: &str, _: &SideMaterial, _: u64) {}
            fn settled(&self, _: &ThreadId, _: &str, _: &SideMaterial, _: u64, _: &ModelResponse) {}
            fn forget(&self, thread: &ThreadId) {
                self.forgotten.lock().unwrap().push(thread.as_str().to_owned());
            }
            fn cancel(&self, thread: &ThreadId) {
                self.cancelled.lock().unwrap().push(thread.as_str().to_owned());
            }
        }
        struct CountedRebuild(Arc<Recording>, AtomicU64);
        #[async_trait]
        impl NextMainRequest for CountedRebuild {
            async fn next(&self, _: &ThreadId) -> Option<SideMaterial> {
                self.1.fetch_add(1, Ordering::SeqCst);
                Some(material(self.0.clone()))
            }
            async fn has_next(&self, _: &ThreadId) -> bool {
                true
            }
        }

        let store = Arc::new(SideQuestionStore::new());
        let warm = Arc::new(RecordWarm { forgotten: Mutex::default(), cancelled: Mutex::default() });
        store.bind_warm(warm.clone());
        let ended: Arc<Mutex<Vec<(String, SideEnd)>>> = Arc::default();
        let sink = ended.clone();
        store.on_end(move |t, end| sink.lock().unwrap().push((t.as_str().to_owned(), end)));

        let t1 = ThreadId::from("t1");
        let t2 = ThreadId::from("t2");
        let c1 = store.capture(&t1, request(1), Arc::new(Tagged("one")), idle_material(), false);
        store.settle(&c1, Some(ModelResponse::default()));
        let c2 = store.capture(&t2, request(2), Arc::new(Tagged("two")), idle_material(), false);
        store.settle(&c2, Some(ModelResponse::default()));

        store.rest(&t1).await;
        assert_eq!(store.saved_request(&t1), None, "resting drops the cached request and response");
        assert!(store.saved_request(&t2).is_some(), "other sessions stay cached");
        assert!(warm.forgotten.lock().unwrap().is_empty() && warm.cancelled.lock().unwrap().is_empty(), "resting keeps the warm chain");
        assert!(ended.lock().unwrap().is_empty(), "resting does not fire on_end");

        let provider = Recording::new([MockAttempt::Body(b"t:rebuilt\ndone\n".to_vec())]);
        let next = Arc::new(CountedRebuild(provider, AtomicU64::new(0)));
        let side = service(&store, next.clone());
        assert_eq!(ask_side_question(&side, &t1, "q", true).await.unwrap(), "rebuilt");
        assert_eq!(next.1.load(Ordering::SeqCst), 1, "rebuilt from committed history");
    }

    #[tokio::test]
    async fn has_request_checks_without_building_or_retaining_a_request() {
        struct SwitchingRebuild {
            provider: Mutex<Arc<Recording>>,
            builds: AtomicU64,
        }
        #[async_trait]
        impl NextMainRequest for SwitchingRebuild {
            async fn next(&self, _: &ThreadId) -> Option<SideMaterial> {
                self.builds.fetch_add(1, Ordering::SeqCst);
                Some(material(self.provider.lock().unwrap().clone()))
            }
            async fn has_next(&self, _: &ThreadId) -> bool {
                true
            }
        }

        let store = Arc::new(SideQuestionStore::new());
        let first = Recording::new([MockAttempt::Body(b"t:stale\ndone\n".to_vec())]);
        let updated = Recording::new([MockAttempt::Body(b"t:fresh\ndone\n".to_vec())]);
        let next = Arc::new(SwitchingRebuild { provider: Mutex::new(first), builds: AtomicU64::new(0) });
        let side = service(&store, next.clone());

        assert!(side.has_request(&thread()).await);
        assert_eq!(next.builds.load(Ordering::SeqCst), 0, "has_request builds nothing");

        *next.provider.lock().unwrap() = updated;
        assert_eq!(ask_side_question(&side, &thread(), "q", true).await.unwrap(), "fresh");
        assert_eq!(next.builds.load(Ordering::SeqCst), 1, "send builds freshly from current history");
    }

    #[test]
    fn acp_handoff_overflow_byte_fact_tracks_route_and_clears_on_success_or_end() {
        let store = SideQuestionStore::new();
        let t1 = ThreadId::from("t1");
        let t2 = ThreadId::from("t2");
        let acp_a = ("acp-antigravity".to_owned(), "gemini-4-neon".to_owned());
        let acp_b = ("acp-antigravity".to_owned(), "gemini-4-flash".to_owned());
        let anthropic = ("anthropic".to_owned(), "claude-opus-4-6".to_owned());

        assert_eq!(store.acp_handoff_room_floor(&t1, &acp_a), None);

        store.record_acp_handoff_overflow(&t1, &acp_a, 180);
        store.record_acp_handoff_overflow(&t2, &acp_a, 240);
        assert_eq!(store.acp_handoff_room_floor(&t1, &acp_a), Some(181));
        assert_eq!(store.acp_handoff_room_floor(&t2, &acp_a), Some(241));

        store.record_acp_handoff_overflow(&t1, &acp_a, 120);
        assert_eq!(store.acp_handoff_room_floor(&t1, &acp_a), Some(181));
        store.record_acp_handoff_overflow(&t1, &acp_a, 260);
        assert_eq!(store.acp_handoff_room_floor(&t1, &acp_a), Some(261));

        store.end(&t1, SideEnd::Route);
        assert_eq!(store.acp_handoff_room_floor(&t1, &acp_a), Some(261), "a reverted hop is still on the original route");
        assert_eq!(store.acp_handoff_room_floor(&t1, &acp_b), None);
        assert_eq!(store.acp_handoff_room_floor(&t1, &acp_a), None);
        assert_eq!(store.acp_handoff_room_floor(&t2, &acp_a), Some(241));

        store.record_acp_handoff_overflow(&t1, &acp_a, 180);
        store.retire_compaction_fork(&t1);
        assert_eq!(store.acp_handoff_room_floor(&t1, &acp_a), None);
        assert_eq!(store.acp_handoff_room_floor(&t2, &acp_a), Some(241));

        for end in [SideEnd::Transcript, SideEnd::Detach, SideEnd::Tombstone, SideEnd::Unload] {
            store.record_acp_handoff_overflow(&t1, &acp_a, 180);
            assert_eq!(store.acp_handoff_room_floor(&t1, &acp_a), Some(181));
            store.end(&t1, end);
            assert_eq!(store.acp_handoff_room_floor(&t1, &acp_a), None, "{end:?}");
        }
        assert_eq!(store.acp_handoff_room_floor(&t2, &acp_a), Some(241));
        assert_eq!(store.acp_handoff_room_floor(&t2, &anthropic), None);
    }
}
