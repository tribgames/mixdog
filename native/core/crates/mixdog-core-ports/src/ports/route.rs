//! The session side of a route change: following the adopted route, applying session tuning,
//! applying or clearing a pending route, and the chat fan-out of a bot's saved route.
//!
//! Adopting a route (resolving it, saving the model settings, refreshing the effort) is the
//! route service's; it runs first and leaves the adopted route on [`LiveRoute`]. What this
//! port decides is what that route does to the thread: nothing, a tune, a switch in place, a
//! recreated empty session, or a pick held for the next turn.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use async_trait::async_trait;
use mixdog_agent::compact::fresh::SUMMARY_PREFIX;
use mixdog_core_api::ids::ThreadId;
use mixdog_store::schema::record::Header;
use mixdog_tools::orch::util::PortError;
use serde_json::Map;
use serde_json::Value;

use super::memory_source::ThreadMessages;
use super::threads::ThreadState;

/// A route as the runtime holds it (Node's route object): `provider`, `model`, `fast`,
/// `effort`, `effectiveEffort`, `autoEffort`, `modelParameters`, context fields.
pub type Route = Map<String, Value>;

/// Internal metadata on a held Desktop model pick, not a provider route parameter.
pub const PRE_SWITCH_COMPACTION: &str = "preSwitchCompaction";

/// `AGENT_ROUTE_KEYS` of `agent-profile-changes.mjs`.
pub const AGENT_ROUTE_KEYS: [&str; 9] =
    ["provider", "model", "effort", "fast", "autoEffort", "effortAuto", "modelParameters", "contextPercent", "contextTokens"];

/// `TUNED_PARAMETERS`: `serviceTier` and the OpenRouter sort parameter.
const TUNED_PARAMETERS: [&str; 2] = ["serviceTier", "providerSort"];

/// The options of `setRoute` the session side reads.
#[derive(Clone, Default, Debug)]
pub struct FollowOptions {
    pub defer_until_next_turn: bool,
    pub switch_established: bool,
    pub apply_to_current_session: bool,
    pub compact_before_switch: bool,
    /// The session generation the selection was enqueued under (`originGeneration`, else the
    /// generation when it was opened). Only an addressed selection holds a lease on it.
    pub lease: Option<u64>,
}

impl FollowOptions {
    fn switch_established(&self) -> bool {
        self.apply_to_current_session || self.switch_established
    }

    fn addressed(&self) -> bool {
        self.switch_established() || self.defer_until_next_turn
    }
}

/// What a follow produced: the recorded model-switch boundary, when the conversation was
/// switched in place (`{ ...getRoute(), modelSwitch }`).
#[derive(Clone, PartialEq, Default, Debug)]
pub struct Followed {
    pub model_switch: Option<Value>,
}

/// The runtime's live route per thread (`getRoute` / `setRouteState`).
pub trait LiveRoute: Send + Sync {
    fn route(&self, thread: &ThreadId) -> Route;
    /// Makes a route held by an earlier process the live one again
    /// (`setRouteState(resolveRoute(config, held))`).
    fn adopt_held(&self, thread: &ThreadId, held: &Route);
    /// Seat a restored pick in the chooser only if no other selection replaced it.
    fn adopt_held_if(&self, _thread: &ThreadId, _expected: &Route, _held: &Route) {}
}

/// What the session and the runtime around it do for a route change (the session side is
/// `session::SessionRouteAdapter`).
///
/// Every thread is an addressed session (each client reaches the core through the daemon, by
/// thread id), so an empty session is always updated in place.
#[async_trait]
pub trait RouteSession: Send + Sync {
    /// The session generation; an addressed thread keeps one for its lifetime.
    fn generation(&self, thread: &ThreadId) -> u64;
    /// `session.liveTurnMessages`: the first turn's working messages before they are committed.
    async fn live_turn_messages(&self, thread: &ThreadId) -> Result<Vec<Value>, PortError>;
    /// Whether [`live_turn_messages`](Self::live_turn_messages) holds any row: a turn runs. A session that holds the rows answers
    /// without copying them.
    async fn turn_running(&self, thread: &ThreadId) -> Result<bool, PortError> {
        Ok(!self.live_turn_messages(thread).await?.is_empty())
    }
    /// `hasUserConversationMessage`: a user message that is not a protected context turn, a
    /// reference-files message or a summary anchor.
    fn has_user_conversation(&self, messages: &[Value]) -> bool;
    /// `updateSessionRoute`: applies the fields, resets the session for a changed route (and
    /// strips provider replay and context readings on `cross_provider`), rebuilds the prompt's
    /// `Model:` line and saves. `false` when the session is closed or gone.
    async fn update_route(&self, thread: &ThreadId, fields: Route, cross_provider: bool) -> Result<bool, PortError>;
    /// Records a display-only boundary on the switch anchor message (see
    /// [`record_transcript_boundary`]); `false` when there is no message to mark.
    async fn record_boundary(&self, thread: &ThreadId, field: &str, boundary: Value) -> Result<bool, PortError>;
    /// `rebuildToolSurfaceForProviderWithMigration`.
    async fn rebuild_tool_surface(&self, thread: &ThreadId, provider: &str) -> Result<(), PortError>;
    /// The fallback chain of a Lead-class session on `provider/model` (`ownerRouteFallbacks`);
    /// `None` for a session with no owner agent (an agent's session keeps its own). `Err` when
    /// the bot route store could not be read: the switch then fails rather than take a chain
    /// from the wrong source.
    async fn owner_fallbacks(&self, thread: &ThreadId, header: &Header, provider: &str, model: &str) -> Result<Option<Vec<Value>>, PortError>;
    /// `writeStatuslineRoute`.
    fn write_statusline(&self, thread: &ThreadId, route: &Route);
    /// `invalidateContextStatusCache`.
    fn invalidate_context_status(&self, thread: &ThreadId);
    /// Whether the thread's runtime is up (loaded): a deferred pick ends with its runtime.
    fn loaded(&self, _thread: &ThreadId) -> bool {
        true
    }
}

/// A failure that a retry cannot mend: the thread is gone, or the pick or the caller is refused for good.
fn permanent(error: &PortError) -> bool {
    matches!(error, PortError::NotFound { .. } | PortError::Invalid { .. } | PortError::Denied(_) | PortError::Refused { .. })
}

use mixdog_js::truthy_opt as truthy;

fn text<'a>(map: &'a Map<String, Value>, key: &str) -> &'a str {
    map.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// Whether two routes (or a route and a session record) name the same provider and model.
fn same_model(a: &Map<String, Value>, b: &Map<String, Value>) -> bool {
    text(a, "provider") == text(b, "provider") && text(a, "model") == text(b, "model")
}

/// Whether the thread has a materialized session: the one query the directory, `contextStatus`, `getSessionUsage` and the
/// inheritance preflight ask. The thread record exists from `thread/start`; the session is made on it when its route is
/// seated (a model on the header) and a conversation only ever exists on a seated route (rows). A record with neither is a
/// reservation. Nothing is stored for it, so it never reaches a transcript, a listing or a migration.
pub fn has_session(header: &Header, rows: &[Value]) -> bool {
    header_names_session(header) || !rows.is_empty()
}

/// A header that names a model is a session on its own: [`has_session`] needs no rows for it.
pub fn header_names_session(header: &Header) -> bool {
    !text(header, "model").is_empty()
}

/// A compaction's summary, under this build's wording or an earlier one.
pub fn is_summary_anchor(message: &Value) -> bool {
    mixdog_store::user_message_kind::is_summary_message(message)
        || (message.get("role").and_then(Value::as_str) == Some("user")
            && message.get("content").and_then(Value::as_str).is_some_and(|c| c.starts_with(SUMMARY_PREFIX)))
}

/// The effort a route is on, as clients read it (the runtime facade's `effort` getter, `runtime-facade.mjs:74`): the effective
/// effort the provider's clamp left, else the requested one, else the preset's.
pub fn facade_effort(route: &Route) -> Option<&Value> {
    let preset_effort = route.get("preset").and_then(|preset| preset.get("effort"));
    [route.get("effectiveEffort"), route.get("effort"), preset_effort].into_iter().find(|v| truthy(*v)).flatten()
}

/// `heldRoutePick`: the route fields a model pick held for the next turn keeps on its session.
pub fn held_route_pick(route: &Route) -> Route {
    let mut pick = Route::new();
    let mut put = |key: &str, value: Value| {
        pick.insert(key.to_owned(), value);
    };
    put("provider", route.get("provider").cloned().unwrap_or(Value::Null));
    put("model", route.get("model").cloned().unwrap_or(Value::Null));
    if truthy(route.get("preset")) {
        put("preset", route["preset"].clone());
    }
    if let Some(effort) = route.get("effort") {
        put("effort", effort.clone());
    }
    // The pick's applied effort travels with it: the thread state reads its effort off the pick (`facade_effort`).
    if truthy(route.get("effectiveEffort")) {
        put("effectiveEffort", route["effectiveEffort"].clone());
    }
    put("fast", Value::Bool(route.get("fast") == Some(&Value::Bool(true))));
    if truthy(route.get("modelParameters")) {
        put("modelParameters", route["modelParameters"].clone());
    }
    if let Some(percent) = route.get("contextPercent") {
        put("contextPercent", percent.clone());
    }
    if let Some(default) = route.get("contextDefaultPercent").filter(|_| text(route, "provider").starts_with("acp-")) {
        put("contextDefaultPercent", default.clone());
    }
    if let Some(tokens) = route.get("contextTokens")
        && (truthy(Some(tokens)) || tokens.is_null())
    {
        put("contextTokens", tokens.clone());
    }
    if truthy(route.get("selectedContextWindow")) {
        put("selectedContextWindow", route["selectedContextWindow"].clone());
    }
    if truthy(route.get("account")) {
        put("account", route["account"].clone());
    }
    for key in ["routeFallbacks", "routeFallbackSource"] {
        if let Some(value) = route.get(key) {
            put(key, value.clone());
        }
    }
    drop(put);
    mixdog_ai::effort::EffortAuto::carry_field_map(route, &mut pick);
    pick
}

/// `modelSwitchAnchorIndex`: the last message before a trailing unanswered prompt, which a
/// retry may rewind; else the last non-system message.
pub fn model_switch_anchor_index(messages: &[Value]) -> Option<usize> {
    let role = |m: &Value| m.get("role").and_then(Value::as_str).map(str::to_owned);
    let mut index = messages.len() as isize - 1;
    while index >= 0 && matches!(role(&messages[index as usize]).as_deref(), Some("user" | "system")) {
        index -= 1;
    }
    if index >= 0 {
        return Some(index as usize);
    }
    messages.iter().rposition(|m| role(m).as_deref() != Some("system"))
}

/// `recordTranscriptBoundary`: appends `boundary` to `meta[field]` of the switch anchor
/// message unless `same` finds it recorded; the anchor is replaced, not edited in place (the
/// session log diffs messages by identity). `false` when there is no anchor.
pub fn record_transcript_boundary(messages: &mut [Value], field: &str, boundary: Value, same: impl Fn(&Value) -> bool) -> bool {
    let Some(index) = model_switch_anchor_index(messages) else { return false };
    let anchor = &messages[index];
    let mut switches: Vec<Value> = anchor.pointer(&format!("/meta/{field}")).and_then(Value::as_array).cloned().unwrap_or_default();
    if switches.iter().any(same) {
        return true;
    }
    switches.push(boundary);
    let mut next = anchor.clone();
    let meta = next.as_object_mut().expect("a message is an object").entry("meta").or_insert_with(|| Value::Object(Map::new()));
    if !meta.is_object() {
        *meta = Value::Object(Map::new());
    }
    meta.as_object_mut().expect("meta is an object").insert(field.to_owned(), Value::Array(switches));
    messages[index] = next;
    true
}

pub struct SessionRoutes {
    threads: Arc<dyn ThreadState>,
    messages: Arc<dyn ThreadMessages>,
    session: Arc<dyn RouteSession>,
    live: Arc<dyn LiveRoute>,
    /// A deferred pick and the generation it was made under (`pending`).
    pending: Mutex<HashMap<String, Option<u64>>>,
}

/// The thread's live route as the session holds it.
#[derive(Clone, PartialEq, Debug)]
pub struct ThreadRouteView {
    pub provider: String,
    pub model: String,
    pub fast: bool,
    pub effort: Option<String>,
    pub effort_auto: Option<mixdog_ai::effort::EffortAuto>,
}

impl SessionRoutes {
    pub fn new(threads: Arc<dyn ThreadState>, messages: Arc<dyn ThreadMessages>, session: Arc<dyn RouteSession>, live: Arc<dyn LiveRoute>) -> Self {
        Self { threads, messages, session, live, pending: Mutex::new(HashMap::new()) }
    }

    /// The generation a selection addressed to this thread is opened under: its origin when
    /// the surface named one, else now.
    pub fn open_lease(&self, thread: &ThreadId, origin: Option<u64>) -> u64 {
        origin.unwrap_or_else(|| self.session.generation(thread))
    }

    /// The selected model a tuning action addresses. A quota hop writes the seated route on
    /// the session rather than the picker cell; a held pick still takes precedence over it.
    pub async fn tuning_pick(&self, thread: &ThreadId) -> Result<Option<Route>, PortError> {
        let header = self.threads.header(thread).await?;
        let selected = header.get("pendingRoute").and_then(Value::as_object).unwrap_or(&header);
        Ok(header_names_session(selected).then(|| {
            let mut pick = held_route_pick(selected);
            if header.get("pendingRoute").and_then(|held| held.get(PRE_SWITCH_COMPACTION)) == Some(&Value::Bool(true)) {
                pick.insert(PRE_SWITCH_COMPACTION.into(), Value::Bool(true));
            }
            pick
        }))
    }

    /// The route the thread's session runs.
    pub async fn read(&self, thread: &ThreadId) -> Result<ThreadRouteView, PortError> {
        let header = self.threads.header(thread).await?;
        Ok(ThreadRouteView {
            provider: text(&header, "provider").to_owned(),
            model: text(&header, "model").to_owned(),
            fast: header.get("fast") == Some(&Value::Bool(true)),
            effort: header.get("effort").and_then(Value::as_str).filter(|e| !e.is_empty()).map(str::to_owned),
            effort_auto: mixdog_ai::effort::EffortAuto::read_explicit(&header),
        })
    }

    /// `hasRouteHistoryMessage`.
    fn has_route_history(&self, messages: &[Value]) -> bool {
        self.session.has_user_conversation(messages) || messages.iter().any(is_summary_anchor)
    }

    /// `sessionRouteCommitted`: a model reply, a compaction summary or a first turn in flight.
    async fn route_committed(&self, thread: &ThreadId) -> Result<bool, PortError> {
        let live = self.session.live_turn_messages(thread).await?;
        if self.has_route_history(&live) {
            return Ok(true);
        }
        let messages = self.messages.messages(thread).await?;
        Ok(messages.iter().any(|m| m.get("role").and_then(Value::as_str) == Some("assistant") || is_summary_anchor(m)))
    }

    async fn fallback_fields(&self, thread: &ThreadId, header: &Header, route: &Route) -> Result<Route, PortError> {
        let mut fields = Route::new();
        if let Some(chain) = self.session.owner_fallbacks(thread, header, text(route, "provider"), text(route, "model")).await? {
            fields.insert("routeFallbacks".into(), Value::Array(chain));
            if !same_model(route, header) && header.get("routeFallbackSource").and_then(|source| source.get("preset")).is_some() {
                fields.insert("routeFallbackSource".into(), Value::Null);
            }
        } else {
            for key in ["routeFallbacks", "routeFallbackSource"] {
                if let Some(value) = route.get(key) {
                    fields.insert(key.to_owned(), value.clone());
                }
            }
        }
        Ok(fields)
    }

    /// `updateSessionInPlace`: the addressed session takes the route it was asked to run on.
    async fn update_in_place(&self, thread: &ThreadId, header: &Header, cross_provider: bool) -> Result<(), PortError> {
        let route = self.live.route(thread);
        self.update_to(thread, header, &route, cross_provider).await
    }

    async fn update_to(&self, thread: &ThreadId, header: &Header, route: &Route, cross_provider: bool) -> Result<(), PortError> {
        let mut fields = Route::new();
        fields.insert("provider".into(), route.get("provider").cloned().unwrap_or(Value::Null));
        fields.insert("model".into(), route.get("model").cloned().unwrap_or(Value::Null));
        let effort_auto = mixdog_ai::effort::EffortAuto::read_explicit(route);
        fields.insert("fast".into(), Value::Bool(route.get("fast") == Some(&Value::Bool(true))));
        if let Some(mode) = effort_auto {
            fields.insert(mixdog_ai::effort::EffortAuto::KEY.into(), Value::Bool(mode.as_bool()));
            fields.insert(mixdog_ai::effort::EffortAuto::LEGACY_KEY.into(), Value::Null);
        } else {
            fields.insert(mixdog_ai::effort::EffortAuto::KEY.into(), Value::Null);
            if let Some(Value::Bool(legacy)) = route.get(mixdog_ai::effort::EffortAuto::LEGACY_KEY) {
                fields.insert(mixdog_ai::effort::EffortAuto::LEGACY_KEY.into(), Value::Bool(*legacy));
            } else {
                fields.insert(mixdog_ai::effort::EffortAuto::LEGACY_KEY.into(), Value::Null);
            }
        }
        let or_null = |key: &str| if truthy(route.get(key)) { route[key].clone() } else { Value::Null };
        fields.insert("effort".into(), or_null("effectiveEffort"));
        fields
            .insert("modelParameters".into(), if truthy(route.get("modelParameters")) { route["modelParameters"].clone() } else { Value::Object(Map::new()) });
        if let Some(percent) = route.get("contextPercent") {
            fields.insert("contextPercent".into(), percent.clone());
        }
        if let Some(default) = route.get("contextDefaultPercent").filter(|_| text(route, "provider").starts_with("acp-")) {
            fields.insert("contextDefaultPercent".into(), default.clone());
        }
        fields.insert("contextTokens".into(), or_null("contextTokens"));
        fields.insert("selectedContextWindow".into(), or_null("selectedContextWindow"));
        fields.insert("account".into(), or_null("account"));
        fields.extend(self.fallback_fields(thread, header, route).await?);
        if !self.session.update_route(thread, fields.clone(), cross_provider).await? {
            let mut unset = Vec::new();
            fields.shift_remove(mixdog_ai::effort::EffortAuto::KEY);
            fields.shift_remove(mixdog_ai::effort::EffortAuto::LEGACY_KEY);
            if let Some(mode) = effort_auto {
                mode.write_to_patch(&mut fields, &mut unset);
            } else {
                unset.push(mixdog_ai::effort::EffortAuto::KEY.to_owned());
                if let Some(Value::Bool(legacy)) = route.get(mixdog_ai::effort::EffortAuto::LEGACY_KEY) {
                    fields.insert(mixdog_ai::effort::EffortAuto::LEGACY_KEY.into(), Value::Bool(*legacy));
                } else {
                    unset.push(mixdog_ai::effort::EffortAuto::LEGACY_KEY.to_owned());
                }
            }
            self.threads.patch_header(thread, fields, unset).await?;
        }
        self.session.rebuild_tool_surface(thread, text(route, "provider")).await?;
        self.session.write_statusline(thread, route);
        Ok(())
    }

    /// `switchSessionInPlace`: the recorded boundary, or `None` when the session has nothing
    /// to mark (or the model is unchanged).
    async fn switch_in_place(&self, thread: &ThreadId, header: &Header) -> Result<Option<Value>, PortError> {
        let route = self.live.route(thread);
        self.switch_to(thread, header, &route).await
    }

    async fn switch_to(&self, thread: &ThreadId, header: &Header, route: &Route) -> Result<Option<Value>, PortError> {
        if same_model(route, header) {
            self.update_to(thread, header, route, false).await?;
            return Ok(None);
        }
        let at = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
        let boundary = serde_json::json!({ "provider": route.get("provider"), "modelId": route.get("model"), "at": at });
        let recorded = self.session.record_boundary(thread, "modelSwitches", boundary.clone()).await?;
        self.update_to(thread, header, route, true).await?;
        Ok(recorded.then_some(boundary))
    }

    /// `continueSessionInModel`'s session half: the adopted route switches the conversation in
    /// place whatever it holds, then drops the stale context gauge and any held pick. The
    /// recorded boundary, or `None` when nothing switched.
    pub async fn switch_now(&self, thread: &ThreadId) -> Result<Option<Value>, PortError> {
        let header = self.threads.header(thread).await?;
        let model_switch = self.switch_in_place(thread, &header).await?;
        self.session.invalidate_context_status(thread);
        self.clear_pending(thread).await?;
        Ok(model_switch)
    }

    /// `refreshSessionFallbacks`: a same-model selection restarts the chain when the owner's no
    /// longer matches the session's.
    async fn refresh_fallbacks(&self, thread: &ThreadId, header: &Header) -> Result<(), PortError> {
        let fields = self.fallback_fields(thread, header, &self.live.route(thread)).await?;
        let chain_changed = fields.get("routeFallbacks").is_some_and(|chain| {
            let held = header.get("routeFallbacks").filter(|v| truthy(Some(*v))).cloned().unwrap_or(Value::Array(Vec::new()));
            mixdog_js::json_stringify(chain) != mixdog_js::json_stringify(&held)
        });
        let source_changed = fields.get("routeFallbackSource").is_some_and(|source| {
            let held = header.get("routeFallbackSource").filter(|v| truthy(Some(*v))).cloned().unwrap_or(Value::Null);
            mixdog_js::json_stringify(source) != mixdog_js::json_stringify(&held)
        });
        if !chain_changed && !source_changed {
            return Ok(());
        }
        self.session.update_route(thread, fields, false).await.map(|_| ())
    }

    /// `applySessionTuning`: effort / Fast / parameters of the live route onto the session, when
    /// the session runs that route (a selection for the heir must not leak into its source).
    pub async fn tune(&self, thread: &ThreadId) -> Result<(), PortError> {
        let header = self.threads.header(thread).await?;
        let route = self.live.route(thread);
        let mut set = Map::new();
        // The selected route may belong to the next turn. Its persisted pick is also the thread state's source, so tuning
        // must move that pick even while the running session still uses another model.
        if let Some(held) = header.get("pendingRoute") {
            let mut pick = held_route_pick(&route);
            if held.get(PRE_SWITCH_COMPACTION) == Some(&Value::Bool(true)) {
                pick.insert(PRE_SWITCH_COMPACTION.into(), Value::Bool(true));
            }
            set.insert("pendingRoute".into(), Value::Object(pick));
        }
        if !same_model(&header, &route) {
            return if set.is_empty() { Ok(()) } else { self.threads.patch_header(thread, set, Vec::new()).await };
        }
        let mut unset = Vec::new();
        set.insert("fast".into(), Value::Bool(route.get("fast") == Some(&Value::Bool(true))));
        if let Some(mode) = mixdog_ai::effort::EffortAuto::read_explicit(&route) {
            mode.write_to_patch(&mut set, &mut unset);
        } else if let Some(Value::Bool(legacy)) = route.get(mixdog_ai::effort::EffortAuto::LEGACY_KEY) {
            set.insert(mixdog_ai::effort::EffortAuto::LEGACY_KEY.into(), Value::Bool(*legacy));
        } else {
            unset.push(mixdog_ai::effort::EffortAuto::KEY.into());
            unset.push(mixdog_ai::effort::EffortAuto::LEGACY_KEY.into());
        }
        set.insert("effort".into(), if truthy(route.get("effectiveEffort")) { route["effectiveEffort"].clone() } else { Value::Null });
        let mut parameters = header.get("modelParameters").and_then(Value::as_object).cloned().unwrap_or_default();
        for key in TUNED_PARAMETERS {
            parameters.shift_remove(key);
            if let Some(value) = route.get("modelParameters").and_then(|p| p.get(key)).filter(|v| truthy(Some(*v))) {
                parameters.insert(key.to_owned(), value.clone());
            }
        }
        set.insert("modelParameters".into(), Value::Object(parameters));
        self.threads.patch_header(thread, set, unset).await?;
        self.session.write_statusline(thread, &route);
        self.session.invalidate_context_status(thread);
        Ok(())
    }

    fn pending_lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Option<u64>>> {
        self.pending.lock().expect("pending picks lock")
    }

    /// [`has_session`] over the thread's record, its rows read only when the header does not decide.
    async fn record_has_session(&self, thread: &ThreadId, header: &Header) -> Result<bool, PortError> {
        let rows = if header_names_session(header) { Vec::new() } else { self.messages.messages(thread).await? };
        Ok(has_session(header, &rows))
    }

    /// Whether the thread has its session (`getSession()?.id`).
    pub async fn has_session(&self, thread: &ThreadId) -> Result<bool, PortError> {
        let header = self.threads.header(thread).await?;
        self.record_has_session(thread, &header).await
    }

    /// The session `createCurrentSession` builds (`materializeSession`): the created, empty thread takes the live route
    /// onto its record, which is what makes it a session ([`has_session`]). The only way a thread gets one; a route change
    /// ([`Self::follow`]) updates an existing session and creates none.
    pub async fn seat(&self, thread: &ThreadId) -> Result<(), PortError> {
        let header = self.threads.header(thread).await?;
        self.update_in_place(thread, &header, false).await?;
        self.session.invalidate_context_status(thread);
        Ok(())
    }

    async fn hold_pick(&self, thread: &ThreadId, route: &Route, token: Option<u64>, compact_before_switch: bool) -> Result<(), PortError> {
        {
            // One pick per loaded thread: the picks of threads no longer loaded go (their
            // record's `pendingRoute` still applies it when the thread is loaded again).
            let mut pending = self.pending_lock();
            pending.retain(|id, _| id == thread.as_str() || self.session.loaded(&ThreadId::from(id.as_str())));
            pending.insert(thread.as_str().to_owned(), token);
        }
        // Held on the session too, so a restart before the next turn still applies it.
        let mut set = Map::new();
        let mut pick = held_route_pick(route);
        if compact_before_switch {
            pick.insert(PRE_SWITCH_COMPACTION.into(), Value::Bool(true));
        }
        set.insert("pendingRoute".into(), Value::Object(pick));
        self.threads.patch_header(thread, set, Vec::new()).await
    }

    /// What the adopted route does to the thread it was selected for.
    pub async fn follow(&self, thread: &ThreadId, options: &FollowOptions) -> Result<Followed, PortError> {
        // A selection addressed to a conversation belongs to the generation it was enqueued
        // under; once that moved, every session effect is skipped and the current route stands.
        let token = options.addressed().then_some(options.lease).flatten();
        if options.addressed() && token.is_some_and(|t| t != self.session.generation(thread)) {
            return Ok(Followed::default());
        }
        let header = self.threads.header(thread).await?;
        // A reservation has no session to follow: the route it holds is the one the session is created on ([`Self::seat`]).
        if !self.record_has_session(thread, &header).await? {
            self.pending_lock().remove(thread.as_str());
            return Ok(Followed::default());
        }
        let route = self.live.route(thread);
        let key = thread.as_str().to_owned();
        if options.defer_until_next_turn {
            self.hold_pick(thread, &route, token, options.compact_before_switch).await?;
            return Ok(Followed::default());
        }
        // A held pick this selection replaces is dropped from memory only once its record is: a failed write leaves the
        // selection for the next turn, which applies the live route (this one).
        if header.contains_key("pendingRoute") {
            self.threads.patch_header(thread, Map::new(), vec!["pendingRoute".into()]).await?;
        }
        self.pending_lock().remove(&key);
        let same_model = same_model(&route, &header);
        if self.route_committed(thread).await? {
            if !options.switch_established() {
                return Ok(Followed::default());
            }
            // Another model switches the conversation itself; a same-model update (effort,
            // Fast) only tunes the session from its next turn.
            if !same_model {
                let model_switch = self.switch_in_place(thread, &header).await?;
                self.session.invalidate_context_status(thread);
                return Ok(Followed { model_switch });
            }
            self.tune(thread).await?;
            self.refresh_fallbacks(thread, &header).await?;
            return Ok(Followed::default());
        }
        self.update_in_place(thread, &header, false).await?;
        self.session.invalidate_context_status(thread);
        Ok(Followed::default())
    }

    /// The model pick held for the next turn takes effect. The recorded boundary, or `None` when
    /// nothing switched. The held pick is taken off (memory and record) only once it took effect, or was
    /// superseded: a failed switch, or a record write that failed, leaves it in place for the next turn. A
    /// failure no retry mends (the thread is gone, the pick or the thread refused for good) takes it off.
    pub async fn apply_pending(&self, thread: &ThreadId) -> Result<Option<Value>, PortError> {
        let applied = self.try_apply_pending(thread).await;
        if let Err(error) = &applied
            && permanent(error)
        {
            self.pending_lock().remove(thread.as_str());
            // Best effort: a gone thread has no record to clear.
            let _ = self.threads.patch_header(thread, Map::new(), vec!["pendingRoute".into()]).await;
        }
        applied
    }

    /// Turn start consumes only the pick admitted by the actor. The live cell is
    /// the chooser's newest value, not this turn's route.
    pub async fn apply_admitted(&self, thread: &ThreadId, admitted: Option<&Value>) -> Result<(), PortError> {
        let Some(value) = admitted else { return Ok(()) };
        let Some(mut route) = value.as_object().cloned() else { return Ok(()) };
        if !truthy(route.get("provider")) || !truthy(route.get("model")) {
            return Ok(());
        }
        route.shift_remove(PRE_SWITCH_COMPACTION);
        let header = self.threads.header(thread).await?;
        let selected = self.live.route(thread);
        let applied = self.switch_to(thread, &header, &route).await;
        if applied.is_ok() || applied.as_ref().is_err_and(permanent) {
            let expect = Map::from_iter([("pendingRoute".into(), value.clone())]);
            let cleared = self.threads.patch_header_if(thread, expect, Map::new(), vec!["pendingRoute".into()]).await;
            if applied.is_ok() {
                self.session.invalidate_context_status(thread);
                if cleared?.is_none() {
                    self.pending_lock().remove(thread.as_str());
                    // A pick restored from disk may not have been installed in this process's chooser.
                    if same_model(&selected, &header) {
                        self.live.adopt_held_if(thread, &selected, &route);
                    }
                }
            }
        }
        applied.map(|_| ())
    }

    async fn try_apply_pending(&self, thread: &ThreadId) -> Result<Option<Value>, PortError> {
        let mut header = self.threads.header(thread).await?;
        let stored = header.shift_remove("pendingRoute");
        let held = stored.as_ref().and_then(Value::as_object).cloned();
        let selection = self.pending_lock().get(thread.as_str()).copied();
        let adopt = match (selection, &held) {
            // The live route is the latest selection: effort/Fast tuned after the deferred
            // model choice replace it.
            (Some(token), _) => token == Some(self.session.generation(thread)),
            (None, Some(held)) if truthy(held.get("provider")) && truthy(held.get("model")) => {
                // Held by an earlier process: the saved pick becomes the live route again.
                let mut route = held.clone();
                route.shift_remove(PRE_SWITCH_COMPACTION);
                self.live.adopt_held(thread, &route);
                true
            }
            _ => false,
        };
        let model_switch = if adopt {
            let switched = self.switch_in_place(thread, &header).await?;
            self.session.invalidate_context_status(thread);
            switched
        } else {
            None
        };
        {
            let mut pending = self.pending_lock();
            // A pick made meanwhile is the next turn's.
            if pending.get(thread.as_str()).copied() == selection {
                pending.remove(thread.as_str());
            }
        }
        if stored.is_some() {
            self.threads.patch_header(thread, Map::new(), vec!["pendingRoute".into()]).await?;
        }
        Ok(model_switch)
    }

    /// `setRoute.clearPendingRoute`.
    pub async fn clear_pending(&self, thread: &ThreadId) -> Result<(), PortError> {
        self.pending_lock().remove(thread.as_str());
        let header = self.threads.header(thread).await?;
        if header.contains_key("pendingRoute") {
            self.threads.patch_header(thread, Map::new(), vec!["pendingRoute".into()]).await?;
        }
        Ok(())
    }
}

/// The chats a bot has in this process.
pub trait AgentChats: Send + Sync {
    /// The bot's home thread and its hosted room-member sessions; `None` when it has no home.
    fn chats_of(&self, agent_id: &str) -> Option<Vec<ThreadId>>;
}

/// A chat's own route selection (its runtime's `setRoute`, then the projection step).
#[async_trait]
pub trait ChatRouteSetter: Send + Sync {
    async fn set_route(&self, thread: &ThreadId, pick: Route, options: FollowOptions) -> Result<(), PortError>;
}

/// `createAgentRouteFollow`: a bot's saved route reaches the chats it already has, from their
/// next turn; each chat takes its updates one at a time, in publication order.
pub struct AgentRouteFollow {
    chats: Arc<dyn AgentChats>,
    setter: Arc<dyn ChatRouteSetter>,
    /// A chat takes the next update once the one before settled.
    tails: mixdog_rt::KeyedGate,
    /// Ends every queued update and the one in flight ([`Self::close`]).
    cancel: mixdog_rt::CancellationToken,
}

impl AgentRouteFollow {
    pub fn new(chats: Arc<dyn AgentChats>, setter: Arc<dyn ChatRouteSetter>) -> Self {
        Self { chats, setter, tails: mixdog_rt::KeyedGate::new(), cancel: mixdog_rt::CancellationToken::new() }
    }

    /// Shutdown: a slow setter no longer holds the chats behind it.
    pub fn close(&self) {
        self.cancel.cancel();
    }

    /// `sessionRoutePick`.
    fn pick_of(route: &Route) -> Route {
        let mut pick = Route::new();
        pick.insert("sessionOnly".into(), Value::Bool(true));
        for key in AGENT_ROUTE_KEYS {
            if let Some(value) = route.get(key).filter(|v| !v.is_null()) {
                pick.insert(key.to_owned(), value.clone());
            }
        }
        // Stated either way: a route that dropped its pin clears the chat's.
        pick.insert("account".into(), route.get("account").filter(|v| truthy(Some(v))).cloned().unwrap_or(Value::Null));
        pick
    }

    /// Rejects once every chat settled when any refused the route.
    pub async fn follow(&self, agent_id: &str, route: &Route) -> Result<(), PortError> {
        let Some(chats) = self.chats.chats_of(agent_id) else { return Ok(()) };
        if !truthy(route.get("provider")) || !truthy(route.get("model")) {
            return Ok(());
        }
        let pick = Self::pick_of(route);
        let options = FollowOptions { defer_until_next_turn: true, switch_established: true, ..FollowOptions::default() };
        let queued = chats.iter().map(|thread| {
            let (pick, options) = (pick.clone(), options.clone());
            async move {
                self.tails
                    .run(thread.as_str(), &self.cancel, self.setter.set_route(thread, pick, options))
                    .await
                    .unwrap_or_else(|_| Err(PortError::Failed { capability: "agent route".into(), message: "cancelled".into() }))
            }
        });
        let failures = futures_lite_join(queued).await.into_iter().filter(Result::is_err).count();
        if failures > 0 {
            return Err(PortError::Failed { capability: "agent route".into(), message: format!("{failures} chat(s) of {agent_id} did not take the route") });
        }
        Ok(())
    }
}

/// Polls the futures in order, so each chat's turn is queued in publication order.
async fn futures_lite_join<F: std::future::Future>(futures: impl Iterator<Item = F>) -> Vec<F::Output> {
    let mut futures: Vec<std::pin::Pin<Box<F>>> = futures.map(Box::pin).collect();
    let mut done: Vec<Option<F::Output>> = futures.iter().map(|_| None).collect();
    std::future::poll_fn(move |cx| {
        let mut pending = false;
        for (future, slot) in futures.iter_mut().zip(done.iter_mut()) {
            if slot.is_none() {
                match future.as_mut().poll(cx) {
                    std::task::Poll::Ready(value) => *slot = Some(value),
                    std::task::Poll::Pending => pending = true,
                }
            }
        }
        if pending {
            std::task::Poll::Pending
        } else {
            std::task::Poll::Ready(done.iter_mut().map(|slot| slot.take().expect("every future finished")).collect())
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use serde_json::json;

    use super::*;

    fn obj(value: Value) -> Map<String, Value> {
        value.as_object().expect("an object").clone()
    }

    #[test]
    fn a_summary_written_under_an_earlier_note_is_still_a_summary() {
        let first = "A previous model worked on this task and produced the compacted handoff summary below.";
        let earlier = format!(
            "{first} Build on the work already done and avoid duplicating it. The summary covers the session; retained requests and execution records follow it. Actual tool outcomes take precedence over plans or older claims in the summary."
        );
        let row = |lead: &str| json!({ "role": "user", "content": format!("{lead}\nmessages=2 sha256=abcdef0123456789 roles=user:1\n\nBody.") });
        assert!(SUMMARY_PREFIX.starts_with(&earlier) && !SUMMARY_PREFIX.contains('\n'), "1.5.9 knows a summary by its whole text");
        assert!(is_summary_anchor(&row(&earlier)) && is_summary_anchor(&row(SUMMARY_PREFIX)));
        assert!(!is_summary_anchor(&json!({ "role": "user", "content": first })), "a person quoting the sentence");
    }

    #[derive(Default)]
    struct Calls(Mutex<Vec<String>>);
    impl Calls {
        fn log(&self, entry: impl Into<String>) {
            self.0.lock().unwrap().push(entry.into());
        }
        fn all(&self) -> Vec<String> {
            self.0.lock().unwrap().clone()
        }
    }

    struct Threads {
        header: Mutex<Header>,
        calls: Arc<Calls>,
        /// The thread was deleted: every read and write of it is `NotFound`.
        gone: std::sync::atomic::AtomicBool,
    }
    impl Threads {
        fn new(header: Value, calls: Arc<Calls>) -> Self {
            Self { header: Mutex::new(obj(header)), calls, gone: Default::default() }
        }
        fn found(&self) -> Result<(), PortError> {
            if self.gone.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(PortError::NotFound { target: "thread".into(), message: "deleted".into() });
            }
            Ok(())
        }
    }
    #[async_trait]
    impl ThreadState for Threads {
        async fn header(&self, _: &ThreadId) -> Result<Header, PortError> {
            self.found()?;
            Ok(self.header.lock().unwrap().clone())
        }
        async fn patch_header(&self, _: &ThreadId, set: Map<String, Value>, unset: Vec<String>) -> Result<(), PortError> {
            self.found()?;
            let mut header = self.header.lock().unwrap();
            self.calls.log(format!("patch {} -{}", Value::Object(set.clone()), unset.join(",")));
            header.extend(set);
            for key in unset {
                header.shift_remove(&key);
            }
            Ok(())
        }
        async fn patch_header_at(
            &self,
            thread: &ThreadId,
            at: &crate::ports::threads::RunFence,
            expect: Map<String, Value>,
            set: Map<String, Value>,
            unset: Vec<String>,
        ) -> Result<crate::ports::threads::FencedPatch, PortError> {
            crate::ports::threads::patch_at_rest(self, thread, at, expect, set, unset).await
        }
        async fn patch_header_if(
            &self,
            thread: &ThreadId,
            expect: Map<String, Value>,
            set: Map<String, Value>,
            unset: Vec<String>,
        ) -> Result<Option<Map<String, Value>>, PortError> {
            let header = self.header(thread).await?;
            if expect.iter().any(|(key, value)| header.get(key).unwrap_or(&Value::Null) != value) {
                return Ok(Some(
                    expect
                        .into_iter()
                        .map(|(key, _)| {
                            let current = header.get(&key).cloned().unwrap_or(Value::Null);
                            (key, current)
                        })
                        .collect(),
                ));
            }
            self.patch_header(thread, set, unset).await.map(|()| None)
        }
        async fn store_header(&self, thread: &ThreadId, write: crate::ports::threads::HeaderWrite) -> crate::ports::threads::HeaderStored {
            crate::ports::threads::HeaderStored::of_patch(self.patch_header(thread, write.set, write.unset).await)
        }
        fn log_identity(&self, _: &ThreadId) -> Option<String> {
            None
        }
        /// This fake holds nothing but the header it answers.
        async fn held_fields(
            &self,
            thread: &ThreadId,
            keys: &'static [&'static str],
        ) -> Result<serde_json::Map<String, serde_json::Value>, mixdog_tools::orch::util::PortError> {
            Ok(crate::ports::threads::held_of(&self.header(thread).await?, keys))
        }
        async fn publish(&self, _: &ThreadId, _: crate::ports::threads::Section) -> Result<(), PortError> {
            Ok(())
        }
    }

    struct Messages(Vec<Value>);
    #[async_trait]
    impl ThreadMessages for Messages {
        async fn messages(&self, _: &ThreadId) -> Result<Vec<Value>, PortError> {
            Ok(self.0.clone())
        }
    }

    struct Live(Route);
    impl LiveRoute for Live {
        fn route(&self, _: &ThreadId) -> Route {
            self.0.clone()
        }
        fn adopt_held(&self, _: &ThreadId, _: &Route) {}
    }

    struct Session {
        calls: Arc<Calls>,
        generation: u64,
        /// The next route update fails with this (a session write that did not go through, or a refusal).
        fail_update: Mutex<Option<PortError>>,
        /// The threads whose runtime is down.
        unloaded: Mutex<HashSet<String>>,
    }
    impl Session {
        fn new(calls: Arc<Calls>, fail_update: Option<PortError>) -> Self {
            Self { calls, generation: 3, fail_update: Mutex::new(fail_update), unloaded: Mutex::default() }
        }
    }
    #[async_trait]
    impl RouteSession for Session {
        fn generation(&self, _: &ThreadId) -> u64 {
            self.generation
        }
        fn loaded(&self, thread: &ThreadId) -> bool {
            !self.unloaded.lock().unwrap().contains(thread.as_str())
        }
        async fn live_turn_messages(&self, _: &ThreadId) -> Result<Vec<Value>, PortError> {
            Ok(Vec::new())
        }
        fn has_user_conversation(&self, messages: &[Value]) -> bool {
            messages.iter().any(|m| m["role"] == "user")
        }
        async fn update_route(&self, _: &ThreadId, fields: Route, cross: bool) -> Result<bool, PortError> {
            if let Some(error) = self.fail_update.lock().unwrap().take() {
                return Err(error);
            }
            self.calls.log(format!("update {} cross={cross}", fields["model"]));
            Ok(true)
        }
        async fn record_boundary(&self, _: &ThreadId, field: &str, _: Value) -> Result<bool, PortError> {
            self.calls.log(format!("boundary {field}"));
            Ok(true)
        }
        async fn rebuild_tool_surface(&self, _: &ThreadId, provider: &str) -> Result<(), PortError> {
            self.calls.log(format!("surface {provider}"));
            Ok(())
        }
        async fn owner_fallbacks(&self, _: &ThreadId, _: &Header, _: &str, _: &str) -> Result<Option<Vec<Value>>, PortError> {
            Ok(None)
        }
        fn write_statusline(&self, _: &ThreadId, _: &Route) {
            self.calls.log("statusline");
        }
        fn invalidate_context_status(&self, _: &ThreadId) {}
    }

    fn routes(header: Value, messages: Vec<Value>, live: Value) -> (SessionRoutes, Arc<Calls>) {
        let calls = Arc::new(Calls::default());
        let threads = Threads::new(header, calls.clone());
        let session = Session::new(calls.clone(), None);
        let routes = SessionRoutes::new(Arc::new(threads), Arc::new(Messages(messages)), Arc::new(session), Arc::new(Live(obj(live))));
        (routes, calls)
    }

    #[tokio::test]
    async fn an_admitted_turn_applies_its_own_pick_and_leaves_the_later_pick_pending() {
        let admitted = json!({ "provider": "p", "model": "first" });
        let later = json!({ "provider": "q", "model": "later" });
        let (routes, calls) = routes(json!({ "provider": "p", "model": "old", "pendingRoute": later }), established(), later.clone());
        routes.apply_admitted(&thread(), None).await.unwrap();
        assert!(calls.0.lock().unwrap().is_empty(), "a turn admitted without a pick never uses a late one");
        routes.apply_admitted(&thread(), Some(&admitted)).await.unwrap();
        assert!(calls.0.lock().unwrap().iter().any(|call| call == "update \"first\" cross=true"));
        assert_eq!(routes.threads.header(&thread()).await.unwrap()["pendingRoute"], later);
        routes.apply_admitted(&thread(), Some(&later)).await.unwrap();
        assert!(!routes.threads.header(&thread()).await.unwrap().contains_key("pendingRoute"));
    }

    #[tokio::test]
    async fn tuning_a_pending_route_updates_the_selected_effort_without_switching_the_running_model() {
        for running_model in ["old", "next"] {
            let (routes, _) = routes(
                json!({
                    "provider": "p", "model": running_model, "effort": "low",
                    "pendingRoute": { "provider": "p", "model": "next", "effort": "low", (PRE_SWITCH_COMPACTION): true }
                }),
                established(),
                json!({ "provider": "p", "model": "next", "effort": "ultra", "effectiveEffort": "high", "effortAuto": false }),
            );
            assert_eq!(routes.tuning_pick(&thread()).await.unwrap().unwrap()[PRE_SWITCH_COMPACTION], true);
            routes.tune(&thread()).await.unwrap();
            let header = routes.threads.header(&thread()).await.unwrap();
            assert_eq!(facade_effort(header["pendingRoute"].as_object().unwrap()), Some(&json!("high")));
            assert_eq!(header["pendingRoute"]["effortAuto"], false);
            assert_eq!(header["model"], running_model);
            assert_eq!(header["effort"], if running_model == "next" { "high" } else { "low" });
        }
    }

    /// A held pick with no runtime to take it any more goes, as Node's ends with its runtime (`set-route.mjs:398-399`) and is
    /// dropped before its switch (`set-route.mjs:457-462`): a deleted thread's pick on its next apply, a pick refused for good
    /// (and its record) on that apply, and the picks of threads no longer loaded when another is held (one per loaded thread).
    #[tokio::test]
    async fn a_held_pick_no_runtime_can_take_goes_and_one_is_held_per_loaded_thread() {
        let live = json!({"provider": "anthropic", "model": "claude-x"});
        let header = json!({"provider": "openai", "model": "gpt-a"});
        let defer = FollowOptions { switch_established: true, defer_until_next_turn: true, lease: Some(3), ..FollowOptions::default() };
        let held = |routes: &SessionRoutes| routes.pending_lock().keys().cloned().collect::<HashSet<String>>();

        // Deleted: the apply finds no thread, and the pick is gone with it.
        let calls = Arc::new(Calls::default());
        let threads = Arc::new(Threads::new(header.clone(), calls.clone()));
        let routes = SessionRoutes::new(
            threads.clone(),
            Arc::new(Messages(established())),
            Arc::new(Session::new(calls.clone(), None)),
            Arc::new(Live(obj(live.clone()))),
        );
        routes.follow(&thread(), &defer).await.unwrap();
        threads.gone.store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(matches!(routes.apply_pending(&thread()).await, Err(PortError::NotFound { .. })));
        assert_eq!(held(&routes), HashSet::new(), "the deleted thread's pick is gone");

        // Refused for good: the pick and its record go; the next turn has nothing to apply.
        let calls = Arc::new(Calls::default());
        let refused = PortError::Invalid { field: "model".into(), reason: "unknown model".into() };
        let session = Session::new(calls.clone(), Some(refused.clone()));
        let routes = SessionRoutes::new(
            Arc::new(Threads::new(header.clone(), calls.clone())),
            Arc::new(Messages(established())),
            Arc::new(session),
            Arc::new(Live(obj(live.clone()))),
        );
        routes.follow(&thread(), &defer).await.unwrap();
        assert_eq!(routes.apply_pending(&thread()).await, Err(refused));
        assert_eq!(held(&routes), HashSet::new());
        assert!(!routes.threads.header(&thread()).await.unwrap().contains_key("pendingRoute"), "its record is cleared");
        assert_eq!(routes.apply_pending(&thread()).await, Ok(None));

        // Bounded: holding a pick lets the picks of threads no longer loaded go.
        let calls = Arc::new(Calls::default());
        let session = Arc::new(Session::new(calls.clone(), None));
        let routes =
            SessionRoutes::new(Arc::new(Threads::new(header, calls.clone())), Arc::new(Messages(established())), session.clone(), Arc::new(Live(obj(live))));
        for id in ["t1", "t2", "t3"] {
            routes.follow(&ThreadId::from(id), &defer).await.unwrap();
        }
        session.unloaded.lock().unwrap().extend(["t1".to_owned(), "t2".to_owned()]);
        routes.follow(&ThreadId::from("t4"), &defer).await.unwrap();
        assert_eq!(held(&routes), HashSet::from(["t3".to_owned(), "t4".to_owned()]));
    }

    /// A pick held by an earlier process (`pendingRoute` on the record, nothing in memory after the restart) whose switch fails
    /// is still held: the next turn adopts it, and only then is it taken off.
    #[tokio::test]
    async fn a_held_pick_whose_switch_failed_is_kept_for_the_next_turn() {
        let calls = Arc::new(Calls::default());
        let header = json!({"provider": "openai", "model": "gpt-a", "pendingRoute": {"provider": "anthropic", "model": "claude-x"}});
        let threads = Threads::new(header, calls.clone());
        let session = Session::new(calls.clone(), Some(PortError::Failed { capability: "session".into(), message: "index-write-failed".into() }));
        let live = json!({"provider": "anthropic", "model": "claude-x"});
        let routes = SessionRoutes::new(Arc::new(threads), Arc::new(Messages(established())), Arc::new(session), Arc::new(Live(obj(live))));
        assert!(routes.apply_pending(&thread()).await.is_err(), "the switch failed");
        assert!(routes.threads.header(&thread()).await.unwrap().contains_key("pendingRoute"), "the held pick is still held");
        let switched = routes.apply_pending(&thread()).await.unwrap().expect("the retry switches");
        assert_eq!(switched["modelId"], "claude-x");
        assert!(!routes.threads.header(&thread()).await.unwrap().contains_key("pendingRoute"));
    }

    fn thread() -> ThreadId {
        ThreadId::from("t1")
    }

    fn established() -> Vec<Value> {
        vec![json!({"role": "user", "content": "hi"}), json!({"role": "assistant", "content": "yo"})]
    }

    #[tokio::test]
    async fn an_established_session_keeps_its_route_unless_addressed() {
        let (routes, calls) = routes(json!({"provider": "openai", "model": "gpt-a"}), established(), json!({"provider": "anthropic", "model": "claude-x"}));
        let followed = routes.follow(&thread(), &FollowOptions::default()).await.unwrap();
        assert_eq!((followed, calls.all()), (Followed::default(), Vec::<String>::new()));
    }

    #[tokio::test]
    async fn an_addressed_pick_of_another_model_switches_in_place_and_records_the_boundary() {
        let (routes, calls) = routes(json!({"provider": "openai", "model": "gpt-a"}), established(), json!({"provider": "anthropic", "model": "claude-x"}));
        let options = FollowOptions { switch_established: true, ..FollowOptions::default() };
        let followed = routes.follow(&thread(), &options).await.unwrap();
        let boundary = followed.model_switch.expect("a boundary");
        assert_eq!((boundary["provider"].clone(), boundary["modelId"].clone()), (json!("anthropic"), json!("claude-x")));
        assert_eq!(calls.all(), ["boundary modelSwitches", "update \"claude-x\" cross=true", "surface anthropic", "statusline"]);
    }

    #[tokio::test]
    async fn a_same_model_pick_only_tunes_the_session() {
        let (routes, calls) = routes(
            json!({"provider": "openai", "model": "gpt-a", "effortAuto": false, "modelParameters": {"serviceTier": "fast", "keep": "1"}}),
            established(),
            json!({"provider": "openai", "model": "gpt-a", "fast": true, "effectiveEffort": "low", "modelParameters": {}}),
        );
        let options = FollowOptions { switch_established: true, ..FollowOptions::default() };
        routes.follow(&thread(), &options).await.unwrap();
        let header = routes.threads.header(&thread()).await.unwrap();
        assert_eq!((header["fast"].clone(), header["effort"].clone(), header["modelParameters"].clone()), (json!(true), json!("low"), json!({"keep": "1"})));
        assert!(!header.contains_key("effortAuto"));
        assert!(!header.contains_key("autoEffort"));
        assert!(calls.all().contains(&"statusline".to_owned()));
    }

    /// An addressed session is never recreated: an empty one takes the route in place.
    #[tokio::test]
    async fn an_empty_session_takes_the_route_in_place() {
        let live = json!({"provider": "anthropic", "model": "claude-x"});
        let header = json!({"provider": "openai", "model": "gpt-a"});
        let (routes, calls) = routes(header, Vec::new(), live);
        routes.follow(&thread(), &FollowOptions::default()).await.unwrap();
        assert_eq!(calls.all(), ["update \"claude-x\" cross=false", "surface anthropic", "statusline"]);
    }

    /// A route change acts on the session the runtime has (`followSession` over `getSession()`): a thread without one is
    /// left without one, even for a selection addressed to it, and only creating the session ([`SessionRoutes::seat`])
    /// puts the live route on its record.
    #[tokio::test]
    async fn a_route_change_creates_no_session_and_the_seat_does() {
        let live = json!({"provider": "anthropic", "model": "claude-x"});
        let (routes, calls) = routes(json!({"id": "t1", "cwd": "/w"}), Vec::new(), live);
        let options = FollowOptions { apply_to_current_session: true, switch_established: true, ..FollowOptions::default() };
        assert_eq!(routes.follow(&thread(), &options).await.unwrap(), Followed::default());
        assert!(calls.all().is_empty(), "{:?}", calls.all());
        assert!(!routes.has_session(&thread()).await.unwrap());
        routes.seat(&thread()).await.unwrap();
        assert_eq!(calls.all(), ["update \"claude-x\" cross=false", "surface anthropic", "statusline"]);
    }

    #[tokio::test]
    async fn a_stale_lease_skips_every_effect() {
        let (routes, calls) = routes(json!({"provider": "openai", "model": "gpt-a"}), established(), json!({"provider": "anthropic", "model": "claude-x"}));
        let options = FollowOptions { switch_established: true, lease: Some(2), ..FollowOptions::default() };
        assert_eq!(routes.follow(&thread(), &options).await.unwrap(), Followed::default());
        assert!(calls.all().is_empty());
    }

    #[tokio::test]
    async fn a_deferred_pick_is_held_then_applied_at_the_next_turn() {
        let live = json!({"provider": "anthropic", "model": "claude-x", "fast": false, "preset": "p", "contextTokens": 0});
        let (routes, calls) = routes(json!({"provider": "openai", "model": "gpt-a"}), established(), live);
        let options = FollowOptions { switch_established: true, defer_until_next_turn: true, lease: Some(3), ..FollowOptions::default() };
        routes.follow(&thread(), &options).await.unwrap();
        let held = routes.threads.header(&thread()).await.unwrap()["pendingRoute"].clone();
        assert_eq!(held, json!({"provider": "anthropic", "model": "claude-x", "preset": "p", "fast": false}));
        assert!(calls.all().iter().all(|c| !c.starts_with("update")), "a held pick changes nothing yet");
        let switched = routes.apply_pending(&thread()).await.unwrap().expect("a boundary");
        assert_eq!(switched["modelId"], "claude-x");
        assert!(!routes.threads.header(&thread()).await.unwrap().contains_key("pendingRoute"));
        assert_eq!(routes.apply_pending(&thread()).await.unwrap(), None);
    }

    #[test]
    fn held_route_pick_preserves_fallback_fields_and_explicit_null_clears() {
        let chain = json!([{ "provider": "anthropic", "model": "claude-sonnet", "effort": "low" }]);
        let source = json!({ "preset": "preset-b" });
        let pick = held_route_pick(&obj(json!({
            "provider": "xai",
            "model": "grok",
            "fast": true,
            "contextTokens": null,
            "routeFallbacks": chain,
            "routeFallbackSource": source,
        })));
        assert_eq!(pick.get("routeFallbacks"), Some(&chain));
        assert_eq!(pick.get("routeFallbackSource"), Some(&source));
        assert_eq!(pick.get("contextTokens"), Some(&Value::Null));

        let cleared = held_route_pick(&obj(json!({
            "provider": "xai",
            "model": "grok",
            "routeFallbacks": [],
            "routeFallbackSource": null,
            "contextTokens": 0,
        })));
        assert_eq!(cleared.get("routeFallbacks"), Some(&json!([])));
        assert_eq!(cleared.get("routeFallbackSource"), Some(&Value::Null));
        assert!(!cleared.contains_key("contextTokens"), "zero contextTokens remains omitted");
    }

    #[tokio::test]
    async fn held_route_pick_defers_and_applies_fallback_fields_to_session_update() {
        let captured = Arc::new(Mutex::new(Vec::<Route>::new()));
        struct CapturingSession(Arc<Mutex<Vec<Route>>>, bool);
        #[async_trait]
        impl RouteSession for CapturingSession {
            fn generation(&self, _: &ThreadId) -> u64 {
                3
            }
            async fn live_turn_messages(&self, _: &ThreadId) -> Result<Vec<Value>, PortError> {
                Ok(Vec::new())
            }
            fn has_user_conversation(&self, messages: &[Value]) -> bool {
                messages.iter().any(|m| m["role"] == "user")
            }
            async fn update_route(&self, _: &ThreadId, fields: Route, _: bool) -> Result<bool, PortError> {
                self.0.lock().unwrap().push(fields);
                Ok(true)
            }
            async fn record_boundary(&self, _: &ThreadId, _: &str, _: Value) -> Result<bool, PortError> {
                Ok(true)
            }
            async fn rebuild_tool_surface(&self, _: &ThreadId, _: &str) -> Result<(), PortError> {
                Ok(())
            }
            async fn owner_fallbacks(&self, _: &ThreadId, _: &Header, _: &str, _: &str) -> Result<Option<Vec<Value>>, PortError> {
                Ok(self.1.then(Vec::new))
            }
            fn write_statusline(&self, _: &ThreadId, _: &Route) {}
            fn invalidate_context_status(&self, _: &ThreadId) {}
        }

        let task = SessionRoutes::new(
            Arc::new(Threads::new(json!({ "provider": "p", "model": "a", "routeFallbackSource": { "preset": "task" } }), Arc::default())),
            Arc::new(Messages(established())),
            Arc::new(CapturingSession(captured.clone(), true)),
            Arc::new(Live(obj(json!({ "provider": "p", "model": "b" })))),
        );
        task.switch_now(&thread()).await.unwrap();
        assert_eq!(captured.lock().unwrap().pop().unwrap().get("routeFallbackSource"), Some(&Value::Null));

        let chain_b = json!([{ "provider": "anthropic", "model": "claude-sonnet", "effort": "low" }]);
        let source_b = json!({ "preset": "preset-b" });
        let live = json!({
            "provider": "xai",
            "model": "grok",
            "fast": true,
            "contextTokens": null,
            "routeFallbacks": chain_b,
            "routeFallbackSource": source_b,
        });
        let calls = Arc::new(Calls::default());
        let routes = SessionRoutes::new(
            Arc::new(Threads::new(
                json!({
                    "provider": "openai",
                    "model": "gpt-a",
                    "contextTokens": 100000,
                    "routeFallbacks": [{ "provider": "google", "model": "gemini-pro" }],
                    "routeFallbackSource": { "preset": "preset-a" },
                }),
                calls,
            )),
            Arc::new(Messages(established())),
            Arc::new(CapturingSession(captured.clone(), false)),
            Arc::new(Live(obj(live))),
        );
        let defer = FollowOptions { switch_established: true, defer_until_next_turn: true, lease: Some(3), ..FollowOptions::default() };
        routes.follow(&thread(), &defer).await.unwrap();
        let pending = routes.threads.header(&thread()).await.unwrap()["pendingRoute"].clone();
        assert_eq!(pending.get("routeFallbacks"), Some(&chain_b));
        assert_eq!(pending.get("routeFallbackSource"), Some(&source_b));
        assert_eq!(pending.get("contextTokens"), Some(&Value::Null));

        routes.apply_admitted(&thread(), Some(&pending)).await.unwrap();
        let updates = captured.lock().unwrap();
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].get("routeFallbacks"), Some(&chain_b));
        assert_eq!(updates[0].get("routeFallbackSource"), Some(&source_b));
        assert_eq!(updates[0].get("contextTokens"), Some(&Value::Null));
    }

    /// "Has a session" is read from the stored record alone (a model on it, or a conversation), so a record loaded after a
    /// restart answers as it did before, and a 1.4.5 record, which always names its model, is a session.
    #[test]
    fn a_record_has_its_session_when_it_names_a_model_or_holds_a_conversation() {
        let row = [json!({"role": "user", "content": "hi"})];
        assert!(!has_session(&obj(json!({"id": "s", "cwd": "/w"})), &[]));
        assert!(!has_session(&obj(json!({"id": "s", "provider": "openai", "model": ""})), &[]));
        assert!(has_session(&obj(json!({"id": "s", "provider": "openai", "model": "gpt"})), &[]));
        assert!(has_session(&obj(json!({"id": "s"})), &row));
    }

    #[test]
    fn the_boundary_goes_on_the_last_message_before_a_trailing_prompt() {
        let mut messages = vec![
            json!({"role": "system", "content": "s"}),
            json!({"role": "user", "content": "a"}),
            json!({"role": "assistant", "content": "b"}),
            json!({"role": "user", "content": "c"}),
        ];
        assert_eq!(model_switch_anchor_index(&messages), Some(2));
        let boundary = json!({"modelId": "m", "at": 1});
        let same = |e: &Value| e["at"] == 1 && e["modelId"] == "m";
        assert!(record_transcript_boundary(&mut messages, "modelSwitches", boundary.clone(), same));
        assert!(record_transcript_boundary(&mut messages, "modelSwitches", boundary.clone(), same));
        assert_eq!(messages[2]["meta"]["modelSwitches"], json!([boundary]));
        // Nothing but prompts: the last non-system message (`findLastIndex`), not none.
        assert_eq!(model_switch_anchor_index(&[json!({"role": "user"}), json!({"role": "system"})]), Some(0));
        assert_eq!(model_switch_anchor_index(&[json!({"role": "system"})]), None);
    }

    struct Chats;
    impl AgentChats for Chats {
        fn chats_of(&self, agent: &str) -> Option<Vec<ThreadId>> {
            (agent == "bot").then(|| vec![ThreadId::from("home"), ThreadId::from("room")])
        }
    }
    struct Setter(Arc<Calls>);
    #[async_trait]
    impl ChatRouteSetter for Setter {
        async fn set_route(&self, thread: &ThreadId, pick: Route, options: FollowOptions) -> Result<(), PortError> {
            let mut keys: Vec<&str> = pick.keys().map(String::as_str).collect();
            keys.sort_unstable();
            self.0.log(format!("{} {} {} defer={}", thread.as_str(), keys.join(","), pick["model"], options.defer_until_next_turn));
            if thread.as_str() == "room" {
                return Err(PortError::Cancelled);
            }
            Ok(())
        }
    }

    #[tokio::test]
    async fn a_bots_route_reaches_every_chat_and_a_refusal_is_reported_after_all_settled() {
        let calls = Arc::new(Calls::default());
        let follow = AgentRouteFollow::new(Arc::new(Chats), Arc::new(Setter(calls.clone())));
        let route = obj(json!({"provider": "openai", "model": "gpt-6", "effort": null, "fast": true, "other": 1}));
        let error = follow.follow("bot", &route).await.unwrap_err();
        assert_eq!(error, PortError::Failed { capability: "agent route".into(), message: "1 chat(s) of bot did not take the route".into() });
        let pick = "account,fast,model,provider,sessionOnly \"gpt-6\"";
        assert_eq!(calls.all(), [format!("home {pick} defer=true"), format!("room {pick} defer=true")]);
        assert!(follow.follow("nobody", &route).await.is_ok());
        assert!(follow.follow("bot", &obj(json!({"provider": "openai"}))).await.is_ok());
    }

    #[tokio::test]
    async fn explicit_effort_auto_states_survive_held_pick_update_and_tune() {
        use mixdog_ai::effort::EffortAuto;
        struct Capture(Arc<Mutex<Vec<Route>>>);
        #[async_trait]
        impl RouteSession for Capture {
            fn generation(&self, _: &ThreadId) -> u64 {
                1
            }
            async fn live_turn_messages(&self, _: &ThreadId) -> Result<Vec<Value>, PortError> {
                Ok(Vec::new())
            }
            fn has_user_conversation(&self, messages: &[Value]) -> bool {
                messages.iter().any(|m| m["role"] == "user")
            }
            async fn update_route(&self, _: &ThreadId, fields: Route, _: bool) -> Result<bool, PortError> {
                self.0.lock().unwrap().push(fields);
                Ok(true)
            }
            async fn record_boundary(&self, _: &ThreadId, _: &str, _: Value) -> Result<bool, PortError> {
                Ok(true)
            }
            async fn rebuild_tool_surface(&self, _: &ThreadId, _: &str) -> Result<(), PortError> {
                Ok(())
            }
            async fn owner_fallbacks(&self, _: &ThreadId, _: &Header, _: &str, _: &str) -> Result<Option<Vec<Value>>, PortError> {
                Ok(None)
            }
            fn write_statusline(&self, _: &ThreadId, _: &Route) {}
            fn invalidate_context_status(&self, _: &ThreadId) {}
        }

        for (label, state) in [("auto", EffortAuto::Auto), ("manual", EffortAuto::Manual)] {
            let mut live = obj(json!({ "provider": "openai", "model": "gpt-b", "effort": "high", "fast": false }));
            state.write_to(&mut live);

            let pick = held_route_pick(&live);
            assert_eq!(EffortAuto::read_explicit(&pick), Some(state), "held_route_pick preserves {label}");

            let calls = Arc::new(Calls::default());
            let captured: Arc<Mutex<Vec<Route>>> = Arc::default();
            let routes = SessionRoutes::new(
                Arc::new(Threads::new(json!({ "id": "t", "provider": "openai", "model": "gpt-a", "effort": "low", "effortAuto": false }), calls.clone())),
                Arc::new(Messages(established())),
                Arc::new(Capture(captured.clone())),
                Arc::new(Live(live.clone())),
            );
            let defer = FollowOptions { switch_established: true, defer_until_next_turn: true, lease: Some(1), ..FollowOptions::default() };
            routes.follow(&thread(), &defer).await.unwrap();
            let pending = routes.threads.header(&thread()).await.unwrap()["pendingRoute"].clone();
            assert_eq!(EffortAuto::read_explicit_value(&pending), Some(state), "pendingRoute preserves {label}");

            routes.apply_admitted(&thread(), Some(&pending)).await.unwrap();
            let updates = captured.lock().unwrap();
            assert_eq!(updates.len(), 1);
            assert_eq!(EffortAuto::read_explicit(&updates[0]), Some(state), "apply_admitted update preserves {label}");

            let tune_calls = Arc::new(Calls::default());
            let tune_threads = Arc::new(Threads::new(
                json!({ "id": "t", "provider": "openai", "model": "gpt-b", "effort": "high", "fast": false, "autoEffort": true }),
                tune_calls.clone(),
            ));
            let tune_routes =
                SessionRoutes::new(tune_threads.clone(), Arc::new(Messages(Vec::new())), Arc::new(Session::new(tune_calls, None)), Arc::new(Live(live)));
            tune_routes.tune(&thread()).await.unwrap();
            let header = tune_threads.header(&thread()).await.unwrap();
            assert_eq!(EffortAuto::read_explicit(&header), Some(state), "tune preserves {label}");
            assert!(header.get("autoEffort").is_none(), "tune clears legacy autoEffort when writing effortAuto");
            assert_eq!(tune_routes.read(&thread()).await.unwrap().effort_auto, Some(state), "SessionRoutes::read reads {label}");
        }
    }
}
