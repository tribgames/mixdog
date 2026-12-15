use std::sync::Arc;

use async_trait::async_trait;
use mixdog_ai::effort::normalize_effort_input;
use mixdog_ai::providers::antigravity_cli;
use mixdog_ai::service::admin_route::{
    Obj, clean, find_preset, jnum, model_meta_looks_resolved, normalize_workflow_route, persist_adopted_model_settings, persist_lead_route, resolve_route,
    resolve_route_context_state, save_model_settings, selection_auto_effort_capable, selection_fast_capable, truthy, validate_requested_model_selector,
    workflow_preset_id,
};
use mixdog_ai::service::routes::{route_chain, validate_route_chain_providers};
use mixdog_core_api::ids::ThreadId;
use mixdog_tools::orch::util::PortError;
use serde_json::{Value, json};

use super::chain::{RouteFacts, resolve_chain_entry};
use super::model_list::ModelListService;
use mixdog_core_config::config::patch::{apply_config_patch, create_config_patch, guard_lead_fill, lead_route, with_seeds};
use mixdog_core_config::config::{AdoptionGuard, Config};
use mixdog_core_ports::ports::route::FollowOptions;
use mixdog_core_ports::ports::route::Followed;
use mixdog_core_ports::ports::route::PRE_SWITCH_COMPACTION;
use mixdog_core_ports::ports::route::Route;
use mixdog_core_ports::ports::route::SessionRoutes;
use mixdog_core_ports::ports::route::facade_effort;
use mixdog_core_ports::ports::route_write::RouteWriter;

/// The session half of a route change.
#[async_trait]
pub trait SessionFollow: Send + Sync {
    /// The generation an addressed selection is opened under (its origin, else now).
    fn open_lease(&self, thread: &ThreadId, origin: Option<u64>) -> u64;
    async fn follow(&self, thread: &ThreadId, options: &FollowOptions) -> Result<Followed, PortError>;
    async fn tune(&self, thread: &ThreadId) -> Result<(), PortError>;
    async fn tuning_pick(&self, _thread: &ThreadId) -> Result<Option<Route>, PortError> {
        Ok(None)
    }
    /// `continueSessionInModel`'s switch of the conversation in place.
    async fn switch_now(&self, thread: &ThreadId) -> Result<Option<Value>, PortError>;
    /// Whether the thread has its session (`getSession()?.id`).
    async fn has_session(&self, thread: &ThreadId) -> Result<bool, PortError>;
    /// `createCurrentSession`: the thread's session is made on the live route.
    async fn seat(&self, thread: &ThreadId) -> Result<(), PortError>;
}

#[async_trait]
impl SessionFollow for SessionRoutes {
    fn open_lease(&self, thread: &ThreadId, origin: Option<u64>) -> u64 {
        SessionRoutes::open_lease(self, thread, origin)
    }

    async fn follow(&self, thread: &ThreadId, options: &FollowOptions) -> Result<Followed, PortError> {
        SessionRoutes::follow(self, thread, options).await
    }

    async fn tune(&self, thread: &ThreadId) -> Result<(), PortError> {
        SessionRoutes::tune(self, thread).await
    }

    async fn tuning_pick(&self, thread: &ThreadId) -> Result<Option<Route>, PortError> {
        SessionRoutes::tuning_pick(self, thread).await
    }

    async fn switch_now(&self, thread: &ThreadId) -> Result<Option<Value>, PortError> {
        SessionRoutes::switch_now(self, thread).await
    }

    async fn has_session(&self, thread: &ThreadId) -> Result<bool, PortError> {
        SessionRoutes::has_session(self, thread).await
    }

    async fn seat(&self, thread: &ThreadId) -> Result<(), PortError> {
        SessionRoutes::seat(self, thread).await
    }
}

/// The options of `setRoute(next, options)`.
#[derive(Clone, Default, Debug)]
pub struct SetRouteOptions {
    /// `keepMainModel`: `Some(false)` is an explicit main-model choice (the Lead editor, the
    /// setup tool); every other selection keeps the main model.
    pub keep_main_model: Option<bool>,
    /// A conditional fill: never replaces a route that already has a model.
    pub only_if_empty: bool,
    /// An agent child's route belongs to that session alone: nothing is saved.
    pub session_only: bool,
    /// Rejects an unacceptable selection without applying it.
    pub validate_only: bool,
    /// What the session does with the adopted route.
    pub follow: FollowOptions,
}

/// `setFast(value)`: `true`/`false`, or `'ultrafast'`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FastValue {
    Off,
    On,
    Ultrafast,
}

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

pub fn port(e: PortError) -> String {
    match e {
        PortError::Failed { message, .. } | PortError::Unavailable { message, .. } | PortError::Refused { message, .. } => message,
        PortError::NotFound { message, .. } => message,
        PortError::Invalid { reason, .. } => reason,
        PortError::Denied(message) => message,
        PortError::Cancelled => "cancelled".into(),
    }
}

fn same_model(a: &Obj, b: &Obj) -> bool {
    clean(a.get("provider")) == clean(b.get("provider")) && clean(a.get("model")) == clean(b.get("model"))
}

const CONTEXT_KEYS: [&str; 2] = ["contextPercent", "contextTokens"];

fn names_context(route: &Obj) -> bool {
    CONTEXT_KEYS.iter().any(|key| route.contains_key(*key))
}

/// A request that names no Context window keeps `live`'s, and a live route without one stays without one
/// (`contextTokens: null`) rather than taking the model's saved window.
fn keep_context(live: &Obj, requested: &mut Obj) {
    if names_context(requested) {
        return;
    }
    for key in CONTEXT_KEYS {
        if let Some(value) = live.get(key) {
            requested.insert(key.into(), value.clone());
        }
    }
    if !names_context(requested) {
        requested.insert("contextTokens".into(), Value::Null);
    }
}

/// The route whose model settings a write saves: one that did not name a Context window leaves the saved one.
fn settings_route(route: &Obj, names_window: bool) -> Obj {
    let mut route = route.clone();
    if !names_window {
        for key in CONTEXT_KEYS {
            route.shift_remove(key);
        }
    }
    route
}

/// What a saved route choice does to the Lead route.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum LeadWrite {
    Keep,
    Replace,
    /// The choice becomes the Lead only while the config, at its save, holds none.
    SeedIfNone,
}

impl LeadWrite {
    fn of(options: &SetRouteOptions) -> Self {
        if options.keep_main_model == Some(false) { Self::Replace } else { Self::Keep }
    }
}

fn same_pick(a: &Obj, b: &Obj) -> bool {
    let fast = |route: &Obj| route.get("fast") == Some(&Value::Bool(true));
    same_model(a, b) && fast(a) == fast(b) && facade_effort(a) == facade_effort(b)
}

pub struct RouteService {
    pub config: Config,
    pub facts: Arc<dyn RouteFacts>,
    pub writer: Arc<dyn RouteWriter>,
    pub session: Arc<dyn SessionFollow>,
    /// `collectProviderModels`: the rows `model/list` answers, availability applied.
    pub models: Arc<ModelListService>,
    /// The live control threads: [`Self::follow_config`] keeps their empty Main route synced.
    pub controls: Arc<dyn LiveControls>,
}

/// The desktop's live control threads: from a control start until its create, then the loaded thread
/// whose `session` record names it the control session while its actor runs. A failed or cancelled
/// start, an ended actor, a closed, deleted or unloaded thread is not among them; a reopened one is again.
pub trait LiveControls: Send + Sync {
    /// Calls `sync` once for each live control thread, while that thread cannot end: an end that lands after the threads were
    /// listed either leaves the thread out (it landed before the call) or waits until the call returned.
    fn sync_live(&self, sync: &mut dyn FnMut(&ThreadId));
}

impl RouteService {
    /// Once for each adopted config document ([`Config::on_adoption`]), before the write that caused it is
    /// acknowledged, each live control thread with no model takes the model that document resolves to.
    /// Dropping the guard ends it.
    pub fn follow_config(self: &Arc<Self>) -> AdoptionGuard {
        let service = Arc::downgrade(self);
        self.config.on_adoption(move || {
            let Some(service) = service.upgrade() else { return };
            service.controls.sync_live(&mut |thread| {
                // The adoption has no caller to report to: a config that cannot be resolved leaves the route as it is.
                if let Err(error) = service.sync_empty_main_route(thread) {
                    tracing::warn!(%error, "[route] the control route could not follow the config");
                }
            });
        })
    }
}

impl RouteService {
    fn resolve(&self, config: &Obj, request: &Obj) -> Result<Obj, String> {
        resolve_route(config, request, &|p, c| self.facts.is_known(p, c))
    }

    /// `resolveRouteEffort` of a route on `provider`/`model`, with the provider's configured effort and the efforts the
    /// endpoint refused.
    fn resolved_effort(&self, provider: &str, model: &str, route_effort: Option<&str>, model_meta: &Value, fast: bool, params: &Value) -> Option<String> {
        let provider_effort = self.facts.provider_effort(provider);
        let rejected = self.facts.effort_rejection(provider, model);
        mixdog_ai::effort::resolve_route_effort(&mixdog_ai::effort::EffortResolveInput {
            provider,
            model,
            route_effort,
            provider_effort: provider_effort.as_deref(),
            model_meta: Some(model_meta),
            rejected: rejected.as_ref(),
            fast,
            model_parameters: Some(params),
            ..mixdog_ai::effort::EffortResolveInput::default()
        })
    }

    /// A lease holds while the session generation it was opened under stands (an unaddressed
    /// selection holds none).
    fn lease_holds(&self, thread: &ThreadId, lease: Option<u64>) -> bool {
        lease.is_none_or(|token| self.writer.generation(thread) == token)
    }

    /// `completeRequest`: the request, completed from the live route where the caller left gaps.
    fn complete_request(&self, config: &Obj, live: &Route, next: &Obj) -> Result<Obj, String> {
        let mut requested = next.clone();
        validate_requested_model_selector(config, &requested)?;
        if !requested.contains_key("effort") && !truthy(requested.get("provider")) && !truthy(requested.get("model")) && live.contains_key("effort") {
            requested.insert("effort".into(), live["effort"].clone());
            if !requested.contains_key("effortAuto") && !requested.contains_key("autoEffort") {
                mixdog_ai::effort::EffortAuto::carry_field_map(live, &mut requested);
            }
        }
        if !truthy(requested.get("provider")) && truthy(requested.get("model")) && find_preset(config, requested.get("model")).is_none() {
            requested.insert("provider".into(), live.get("provider").cloned().unwrap_or(Value::Null));
        }
        // An account pin names one provider's account: a selection that stays on that provider and says nothing of
        // the pin keeps it.
        if !requested.contains_key("account") && truthy(live.get("account")) && clean(requested.get("provider")) == clean(live.get("provider")) {
            requested.insert("account".into(), live["account"].clone());
        }
        if truthy(requested.get("model")) && same_model(&requested, live) {
            keep_context(live, &mut requested);
        }
        Ok(requested)
    }

    /// `resolveSelectedRoute`: the route a selection resolves to, clamped against the model row.
    async fn resolve_selected_route(&self, thread: &ThreadId, next: &Obj) -> Result<(Obj, bool, Value), String> {
        let config = self.config.agent();
        let provider_explicit = !clean(next.get("provider")).is_empty();
        let requested = self.complete_request(&config, &self.writer.route(thread), next)?;
        let selected = self.resolve(&config, &requested)?;
        let provider = clean(selected.get("provider"));
        let model = clean(selected.get("model"));
        self.facts.ensure_ready(&config, &provider).await?;
        let meta = self.facts.model_meta(&provider, &model);
        if !provider_explicit && !truthy(selected.get("preset")) && !model_meta_looks_resolved(Some(&meta)) && !self.facts.catalog_knows(&model, &provider) {
            return Err(format!("unknown model: {provider}/{model}"));
        }
        let fast_capable = selection_fast_capable(Some(&meta), || {
            let params = selected.get("modelParameters").cloned().unwrap_or(Value::Null);
            let effort_meta = self.facts.effort_meta(&provider, &model);
            let fast = selected.get("fast") == Some(&Value::Bool(true));
            let effort =
                self.resolved_effort(&provider, &model, selected.get("effort").and_then(Value::as_str), effort_meta.as_ref().unwrap_or(&meta), fast, &params);
            self.facts.fast_capable(&provider, &meta, effort.as_deref(), &params)
        });
        let auto_capable = selection_auto_effort_capable(|| {
            let params = selected.get("modelParameters").cloned().unwrap_or(Value::Null);
            self.facts.auto_effort_capable(&provider, &model, &meta, &params)
        });
        let window = self.facts.window_meta(&provider, &model, &meta);
        let state = resolve_route_context_state(&selected, window.as_ref());
        // An exact selection is saved clamped, and not at all when it is the default window; an
        // unknown window keeps it as requested.
        let tokens: Option<Value> =
            if state.context_default_percent.is_none() { selected.get("contextTokens").cloned() } else { state.context_tokens.map(jnum) };
        let requested_tokens = selected.get("contextTokens").cloned();
        let explicit_clear_tokens = requested_tokens.as_ref().is_some_and(Value::is_null);
        let mut fields = selected;
        fields.shift_remove("contextTokens");
        // Tokens that land on the default window select the default, whatever percent travelled
        // with them.
        let at_default = truthy(requested_tokens.as_ref()) && !truthy(tokens.as_ref()) && state.context_default_percent.is_some();
        if at_default {
            fields.insert("contextPercent".into(), state.context_default_percent.map(jnum).unwrap_or(Value::Null));
        }
        let fast = fast_capable && fields.get("fast") == Some(&Value::Bool(true));
        fields.insert("fast".into(), Value::Bool(fast));
        if !auto_capable {
            mixdog_ai::effort::EffortAuto::Manual.write_to(&mut fields);
        }
        // Lets the saved model settings tell a chosen window from the default.
        if let Some(percent) = state.context_default_percent {
            fields.insert("contextDefaultPercent".into(), jnum(percent));
        }
        if let Some(tokens) = tokens.filter(|t| truthy(Some(t))) {
            fields.insert("contextTokens".into(), tokens);
        } else if explicit_clear_tokens && !at_default && !fields.contains_key("contextPercent") {
            fields.insert("contextTokens".into(), Value::Null);
        }
        // A request that names a window resolving to none holds none, not the saved one, when it is resolved again.
        if names_context(&requested) && !names_context(&fields) {
            fields.insert("contextTokens".into(), Value::Null);
        }
        Ok((fields, fast_capable, meta))
    }

    /// `leadFallbackChain`: the Lead's fallback models after this selection, checked like an
    /// agent's chain. An explicit list replaces the stored one (`[]` clears it); a selection
    /// without one keeps it as stored.
    async fn lead_fallback_chain(&self, next: &Obj, primary: &Obj) -> Result<Vec<Value>, String> {
        let config = self.config.agent();
        let stored_preset = find_preset(&config, Some(&Value::from(workflow_preset_id("lead")))).cloned();
        let explicit = next.contains_key("fallbacks");
        let requested = if explicit { next.get("fallbacks").cloned() } else { stored_preset.as_ref().and_then(|p| p.get("fallbacks")).cloned() };
        let Some(requested) = requested.filter(|r| r.as_array().is_some_and(|a| !a.is_empty())) else { return Ok(Vec::new()) };
        let head = |fallbacks: Value| json!({ "provider": primary.get("provider"), "model": primary.get("model"), "fallbacks": fallbacks });
        let fallbacks_of = |route: Option<Value>| route.and_then(|r| r.get("fallbacks").and_then(Value::as_array).cloned()).unwrap_or_default();
        let none = Value::Object(Obj::new());
        if !explicit {
            return Ok(fallbacks_of(normalize_workflow_route(&head(requested), &none, false)?));
        }
        let chain = route_chain(&head(requested))?;
        validate_route_chain_providers(&chain, false)?;
        let stored_chain = route_chain(stored_preset.as_ref().unwrap_or(&none))?;
        // Each entry goes through the agents' normalizer (fast clamp, context window).
        let mut resolved = Vec::new();
        for entry in chain.iter().skip(1) {
            let previous = stored_chain
                .iter()
                .find(|c| c.get("provider") == entry.get("provider") && c.get("model") == entry.get("model"))
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            let entry = entry.as_object().cloned().unwrap_or_default();
            resolved.push(Value::Object(resolve_chain_entry(self.facts.as_ref(), &self.config.agent(), &entry, &previous).await?));
        }
        Ok(fallbacks_of(normalize_workflow_route(&head(Value::Array(resolved)), &none, false)?))
    }

    /// `syncEmptyMainRoute`: a Main route with no model takes the Lead route a reload brought in.
    fn sync_empty_main_route(&self, thread: &ThreadId) -> Result<(), String> {
        if !self.route_lacks_model(thread) {
            return Ok(());
        }
        let resolved = self.resolve(&self.config.agent(), &Obj::new())?;
        if !clean(resolved.get("model")).is_empty() {
            self.writer.set_route_state(thread, resolved);
        }
        Ok(())
    }

    /// `adoptFillWinner`: after a conditional Lead fill of `filled`, adopt the Lead route the file
    /// holds instead when it differs. A route the user has moved off `filled` stays.
    fn adopt_fill_winner(&self, thread: &ThreadId, filled: &Obj) -> Result<bool, String> {
        if !same_model(&self.writer.route(thread), filled) {
            return Ok(false);
        }
        let winner = self.resolve(&self.config.agent(), &Obj::new())?;
        if clean(winner.get("model")).is_empty() || same_model(&winner, filled) {
            return Ok(false);
        }
        self.writer.set_route_state(thread, winner);
        Ok(true)
    }

    /// Saves a route choice: the model's own settings and, as `lead_write` says, the Lead route. What is written is
    /// decided against the Lead the file holds under the write's lock. The model's saved settings come before the
    /// Lead preset's values when the Lead resolves, so a choice that keeps the Lead leaves those of the model the
    /// Lead runs on as they are. Answers the config as this runtime adopts the write and the Lead route written.
    async fn save_route_choice(
        &self,
        selected: &Obj,
        persisted: &Obj,
        fast_capable: bool,
        lead_write: LeadWrite,
        conditional_lead: bool,
    ) -> Result<(Obj, Option<Value>), String> {
        let before = self.config.agent();
        let mut with_lead = before.clone();
        let lead = if lead_write == LeadWrite::Keep { None } else { persist_lead_route(&mut with_lead, &Value::Object(persisted.clone()))? };
        let mut lead_changes = create_config_patch(&before, &with_lead);
        if conditional_lead {
            lead_changes = guard_lead_fill(lead_changes);
        }
        let decided = Arc::new(std::sync::Mutex::new((false, false)));
        let (slot, seeds, picked) = (decided.clone(), before.clone(), selected.clone());
        self.config
            .update_agent(move |agent| {
                let stored = lead_route(agent).and_then(|lead| lead.as_object().cloned()).filter(|lead| !clean(lead.get("model")).is_empty());
                let writes_lead = match lead_write {
                    LeadWrite::Keep => false,
                    LeadWrite::Replace => true,
                    LeadWrite::SeedIfNone => stored.is_none(),
                };
                let saves_settings = writes_lead || !stored.as_ref().is_some_and(|lead| same_model(lead, &picked));
                let mut changes = Vec::new();
                if saves_settings {
                    // Against the settings the file holds now: one another writer saved meanwhile must not outlive the pick.
                    let mut with_settings = agent.clone();
                    save_model_settings(&mut with_settings, &picked, fast_capable);
                    changes.extend(create_config_patch(agent, &with_settings));
                }
                if writes_lead {
                    changes.extend(lead_changes);
                }
                *agent = apply_config_patch(agent, &with_seeds(&seeds, changes));
                *slot.lock().unwrap() = (writes_lead, saves_settings);
                Ok(())
            })
            .await
            .map_err(text)?;
        let (writes_lead, saves_settings) = *decided.lock().unwrap();
        let mut after = if writes_lead { with_lead } else { before };
        if saves_settings {
            save_model_settings(&mut after, selected, fast_capable);
        }
        Ok((after, lead.filter(|_| writes_lead)))
    }

    /// `adoptRoute`: validate, persist and adopt the requested route as the live route. `false`
    /// when the selection no longer owns the route (its lease moved, or a conditional fill found
    /// a model already there).
    async fn adopt_route(&self, thread: &ThreadId, next: &Obj, options: &SetRouteOptions, lead_write: LeadWrite, lease: Option<u64>) -> Result<bool, String> {
        let (selected, fast_capable, meta) = self.resolve_selected_route(thread, next).await?;
        // An explicit composer pick is a write, not a suggested default to silently clamp.
        if options.follow.apply_to_current_session && next.get("fast") == Some(&Value::Bool(true)) {
            let (provider, model) = (clean(selected.get("provider")), clean(selected.get("model")));
            if !fast_capable {
                return Err(format!("fast mode is not available for {provider}/{model}"));
            }
            if next.get("modelParameters").and_then(|p| p.get("serviceTier")).and_then(Value::as_str) == Some("ultrafast")
                && !self.facts.ultrafast_capable(&provider, &meta)
            {
                return Err(format!("ultrafast is not available for {provider}/{model}"));
            }
        }
        // The Lead's fallback chain travels with an explicit main-model choice only; a session's
        // own pick never touches it.
        let mut persisted = selected.clone();
        let session_only = options.session_only;
        if lead_write == LeadWrite::Replace && !session_only {
            persisted.insert("fallbacks".into(), Value::Array(self.lead_fallback_chain(next, &selected).await?));
        }
        if !self.lease_holds(thread, lease) {
            return Ok(false);
        }
        // A conditional fill never replaces a route that already has a model. A Lead route
        // another process persisted may not have reached this runtime yet: the config is re-read
        // here, which adopts it into an empty route, and that route is the winner.
        let has_model = |this: &Self| !clean(this.writer.route(thread).get("model")).is_empty();
        if options.only_if_empty {
            if has_model(self) {
                return Ok(false);
            }
            self.config.reload_full_config().await.map_err(text)?;
            self.sync_empty_main_route(thread)?;
            if has_model(self) {
                return Ok(false);
            }
        }
        // The Lead route a conditional fill wrote, until the file confirms it.
        let mut filled: Option<Obj> = None;
        let route = if session_only {
            // The shared modelSettings bucket and the main model are never written.
            self.resolve(&self.config.agent(), &selected)?
        } else {
            let saved = settings_route(&selected, names_context(next));
            let (after, lead) = self.save_route_choice(&saved, &persisted, fast_capable, lead_write, options.only_if_empty).await?;
            // A seed is never traded for a Lead stored after it: the task runs its own pick.
            filled = lead.as_ref().and_then(Value::as_object).filter(|_| lead_write != LeadWrite::SeedIfNone).cloned();
            // Resolved against the config as adopted: a fill the file skipped is confirmed below.
            let request = if lead.is_some() { json!({ "model": workflow_preset_id("lead") }) } else { Value::Object(selected.clone()) };
            self.resolve(&after, request.as_object().expect("a request is an object"))?
        };
        if !self.lease_holds(thread, lease) || (options.only_if_empty && has_model(self)) {
            return Ok(false);
        }
        self.writer.set_route_state(thread, route);
        // A conditional fill reaches the file only while no Lead route is stored there. When
        // another process wrote one after the re-read above, the file's route replaces the fill.
        let mut replaced = false;
        if let Some(filled) = &filled
            && self.config.confirm_lead_fill(&Value::Object(filled.clone())).await.map_err(text)?.is_some()
        {
            replaced = self.adopt_fill_winner(thread, filled)?;
        }
        // The refresh completes against the route just adopted and only while the selection still owns it.
        self.writer.refresh_route_effort(thread, (!replaced).then_some(meta), true, lease).await.map_err(port)?;
        if !self.lease_holds(thread, lease) {
            return Ok(false);
        }
        self.writer.refresh_statusline_usage(thread, &self.writer.route(thread));
        Ok(true)
    }

    /// `setRoute(next, options)`: the live route after the selection (`{ ...route, modelSwitch }`
    /// when the conversation was switched in place).
    pub async fn set_route(&self, thread: &ThreadId, next: &Obj, options: &SetRouteOptions) -> Result<Value, String> {
        let live = || Value::Object(self.writer.route(thread));
        if options.validate_only {
            self.resolve_selected_route(thread, next).await?;
            return Ok(live());
        }
        // A selection addressed to a conversation belongs to the generation it was enqueued
        // under; once that has moved, every route or session effect is skipped.
        let addressed = options.follow.apply_to_current_session || options.follow.switch_established || options.follow.defer_until_next_turn;
        let lease = addressed.then(|| self.session.open_lease(thread, options.follow.lease));
        if !self.adopt_route(thread, next, options, LeadWrite::of(options), lease).await? {
            return Ok(live());
        }
        let follow = FollowOptions { lease, ..options.follow.clone() };
        let followed = self.session.follow(thread, &follow).await.map_err(port)?;
        Ok(match followed.model_switch {
            Some(boundary) => {
                let mut route = self.writer.route(thread);
                route.insert("modelSwitch".into(), boundary);
                Value::Object(route)
            }
            None => live(),
        })
    }

    /// A new task's draft route, adopted as the live route of the thread-to-be before its record is
    /// composed. The pick is the task's own, as a pick in an established session is: the Lead route
    /// stays, and its fallback chain follows the task only while the task runs on the Lead's model.
    /// While the config holds no Lead route the pick becomes it, so a first install is not left
    /// without one. Fast mode the route cannot hold is refused.
    pub async fn adopt_draft(&self, thread: &ThreadId, draft: &Obj) -> Result<(), String> {
        self.adopt_route(thread, draft, &SetRouteOptions::default(), LeadWrite::SeedIfNone, None).await?;
        if draft.get("fast") == Some(&Value::Bool(true)) && self.writer.route(thread).get("fast") != Some(&Value::Bool(true)) {
            let named = |key: &str| draft.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
            return Err(format!("fast mode is not available for {}/{}", named("provider"), named("model")));
        }
        Ok(())
    }

    /// The route a new task runs on when its draft names none: the live route, with the effort and
    /// Fast facts of its model. A route without a model is refused: no provider model is listed, or
    /// none was chosen (never auto-picked). The route is read again after the catalog read, so a
    /// model chosen meanwhile stands.
    pub async fn ready_default(&self, thread: &ThreadId) -> Result<(), String> {
        if self.route_lacks_model(thread) {
            let listed = !self.models.rows(false, false).await?.is_empty();
            if self.route_lacks_model(thread) {
                return Err(if listed {
                    "No model selected. Choose a model first.".to_owned()
                } else {
                    "No provider models available. Sign in or add an API key in Providers, then choose a model.".to_owned()
                });
            }
        }
        self.writer.refresh_route_effort(thread, None, true, None).await.map_err(port)?;
        Ok(())
    }

    /// `routePreparation` of a resume (`resume.mjs`): the route a thread booted from its record takes the effort fields the
    /// provider's catalog gives it (`effectiveEffort`, `fastCapable`, `effortOptions`), unless the route moved while it loaded. A
    /// provider that cannot be readied leaves the route as it is.
    pub async fn prepare_route(&self, thread: &ThreadId) {
        if self.route_lacks_model(thread) {
            return;
        }
        if let Err(error) = self.writer.refresh_route_effort(thread, None, true, None).await {
            tracing::warn!("thread {}: its resumed route's effort was not refreshed: {error:?}", thread.as_str());
        }
    }

    /// The desktop control session's route, created before any model is chosen, takes the route the
    /// config resolves to and is prepared as a resumed thread's is. The session carries every desktop
    /// call that names no thread, so a provider that cannot be readied does not refuse it: a turn on
    /// the route is refused by its own check.
    pub async fn ready_control(&self, thread: &ThreadId) -> Result<(), String> {
        self.sync_empty_main_route(thread)?;
        self.prepare_route(thread).await;
        Ok(())
    }

    /// `!routeHasModel()`: the live route as it is now.
    fn route_lacks_model(&self, thread: &ThreadId) -> bool {
        clean(self.writer.route(thread).get("model")).is_empty()
    }

    /// The created, empty thread takes the live route onto its header (`materializeSession`: the
    /// session is built on `rt.route`); a route without a model creates no session.
    pub async fn seat_route(&self, thread: &ThreadId) -> Result<(), String> {
        if self.route_lacks_model(thread) {
            return Ok(());
        }
        self.session.seat(thread).await.map_err(port)
    }

    /// The selection is adopted as the live route and the addressed conversation switches onto it in
    /// place: `{ modelSwitch }` with the recorded boundary, else `true` (nothing switched, or the
    /// session moved on while the selection resolved).
    pub async fn continue_session_in_model(&self, thread: &ThreadId, session_id: &str, next: &Obj) -> Result<Value, String> {
        // `!sessionId || !session?.id || session.id !== sessionId`: a runtime without its session has no active one.
        if session_id.is_empty() || session_id != thread.as_str() || !self.session.has_session(thread).await.map_err(port)? {
            return Err(format!("session {session_id} is not the active session"));
        }
        let lease = Some(self.session.open_lease(thread, None));
        if !self.adopt_route(thread, next, &SetRouteOptions::default(), LeadWrite::Keep, lease).await? || !self.lease_holds(thread, lease) {
            return Ok(Value::Bool(true));
        }
        Ok(match self.session.switch_now(thread).await.map_err(port)? {
            Some(boundary) => json!({ "modelSwitch": boundary }),
            None => Value::Bool(true),
        })
    }

    /// `commitRouteTuning`: saves the live route's model settings (a Main-model rewrite only when
    /// the live model is Main), refreshes the effort and tunes the session.
    async fn commit_route_tuning(&self, thread: &ThreadId, fast_capable: bool, meta: Value, session_only: bool) -> Result<(), String> {
        let live = self.writer.route(thread);
        if !session_only {
            let before = self.config.agent();
            let mut after = before.clone();
            save_model_settings(&mut after, &settings_route(&live, false), fast_capable);
            let lead = persist_adopted_model_settings(&mut after, &live, &live, None, &|p, c| self.facts.is_known(p, c))?;
            self.config.save_agent_config(&before, &after, false).await.map_err(text)?;
            if lead.is_some() {
                let route = self.resolve(&after, &json!({ "model": workflow_preset_id("lead") }).as_object().cloned().unwrap_or_default())?;
                self.writer.set_route_state(thread, route);
            }
        }
        self.writer.refresh_route_effort(thread, Some(meta), false, None).await.map_err(port)?;
        self.session.tune(thread).await.map_err(port)
    }

    async fn tuning_route(&self, thread: &ThreadId) -> Result<(Route, bool), String> {
        let mut pick = self.session.tuning_pick(thread).await.map_err(port)?;
        let compact = pick.as_mut().and_then(|p| p.shift_remove(PRE_SWITCH_COMPACTION)) == Some(Value::Bool(true));
        let live = self.writer.route(thread);
        let route = match pick.filter(|pick| !same_model(pick, &live)) {
            Some(pick) => self.resolve(&self.config.agent(), &pick)?,
            None => live,
        };
        Ok((route, compact))
    }

    /// What a pick addressed to the thread is compared with: the route its session is on or holds for its next turn when
    /// the live route is another in any field a pick sets (a quota hop moves the session, not the live route, and an
    /// unloaded thread reads the config's route as live), else the live one.
    pub(super) async fn selected_route(&self, thread: &ThreadId) -> Result<Route, PortError> {
        let pick = self.session.tuning_pick(thread).await?;
        let live = self.writer.route(thread);
        Ok(pick.filter(|pick| !same_pick(pick, &live)).unwrap_or(live))
    }

    /// `setFast(value)`: whether Fast is on afterwards.
    pub async fn set_fast(&self, thread: &ThreadId, value: FastValue) -> Result<bool, String> {
        let (route, _) = self.tuning_route(thread).await?;
        let (provider, model) = (clean(route.get("provider")), clean(route.get("model")));
        let ultra = value == FastValue::Ultrafast;
        let enabled = value != FastValue::Off;
        let meta = self.facts.model_meta(&provider, &model);
        if ultra && !self.facts.ultrafast_capable(&provider, &meta) {
            return Err(format!("ultrafast is not available for {provider}/{model}"));
        }
        let mut other = route.get("modelParameters").filter(|p| truthy(Some(p))).and_then(Value::as_object).cloned().unwrap_or_default();
        let previous_tier = other.shift_remove("serviceTier");
        let mut parameters = route.get("modelParameters").cloned().unwrap_or(Value::Null);
        if ultra {
            other.insert("serviceTier".into(), Value::from("ultrafast"));
            parameters = Value::Object(other);
        } else if previous_tier.as_ref().and_then(Value::as_str) == Some("ultrafast") {
            parameters = Value::Object(other);
        }
        let current_params = route.get("modelParameters").cloned().unwrap_or(Value::Null);
        let effort = self.resolved_effort(&provider, &model, route.get("effort").and_then(Value::as_str), &meta, enabled, &current_params);
        let fast_capable = selection_fast_capable(Some(&meta), || self.facts.fast_capable(&provider, &meta, effort.as_deref(), &current_params));
        if enabled && !fast_capable {
            return Err(format!("fast mode is not available for {provider}/{model}"));
        }
        let mut request = route.clone();
        keep_context(&route, &mut request);
        request.insert("fast".into(), Value::Bool(fast_capable && enabled));
        request.insert("modelParameters".into(), parameters);
        let resolved = self.resolve(&self.config.agent(), &request)?;
        self.writer.set_route_state(thread, resolved);
        self.commit_route_tuning(thread, fast_capable, meta, false).await?;
        Ok(self.writer.route(thread).get("fast") == Some(&Value::Bool(true)))
    }

    /// `toggleFast()`.
    pub async fn toggle_fast(&self, thread: &ThreadId) -> Result<bool, String> {
        let on = self.writer.route(thread).get("fast") == Some(&Value::Bool(true));
        self.set_fast(thread, if on { FastValue::Off } else { FastValue::On }).await
    }

    fn grouped_effort_base<'a>(&self, provider: &str, model: &'a str, level: Option<&str>, params: &Value) -> Option<(&'a str, Value)> {
        let native = antigravity_cli::PROVIDER_ID;
        if provider != native && provider != "acp-antigravity-cli" {
            return None;
        }
        let (base, tier) = antigravity_cli::acp_wire::strip_effort_suffix(model)?;
        let snapshot = self.models.catalog.snapshot();
        let rows = snapshot.models_of(&mixdog_protocol::ProviderId::from(native));
        if rows.iter().any(|row| row.id == model) {
            return None;
        }
        let row = rows.iter().find(|row| row.id == base && !row.hidden)?;
        let offers = |tier: &str| row.reasoning_efforts.iter().any(|effort| effort == tier);
        if !offers(tier) || !level.is_none_or(offers) {
            return None;
        }
        let meta = self.facts.model_meta(native, base);
        if level.is_none() && !selection_auto_effort_capable(|| self.facts.auto_effort_capable(native, base, &meta, params)) {
            return None;
        }
        Some((base, meta))
    }

    async fn follow_effort_base(&self, thread: &ThreadId, pin: &str, route: Obj, meta: Value, session_only: bool, follow: FollowOptions) -> Result<(), String> {
        self.facts.ensure_ready(&self.config.agent(), &clean(route.get("provider"))).await?;
        if !self.lease_holds(thread, follow.lease) {
            return Ok(());
        }
        if !session_only {
            let saved = settings_route(&route, false);
            let fast_capable = selection_fast_capable(Some(&meta), || {
                self.facts.fast_capable(
                    antigravity_cli::PROVIDER_ID,
                    &meta,
                    saved.get("effort").and_then(Value::as_str),
                    saved.get("modelParameters").unwrap_or(&Value::Null),
                )
            });
            let pin = pin.to_owned();
            self.config
                .update_agent(move |agent| {
                    if let Some(Value::Object(main)) = find_preset(agent, agent.get("default")).cloned() {
                        if same_model(&main, &saved) {
                            return Ok(());
                        }
                        if main.get("provider") == saved.get("provider")
                            && clean(main.get("model")) == pin
                            && let Some(presets) = agent.get_mut("presets").and_then(Value::as_array_mut)
                            && let Some(preset) = presets.iter_mut().filter_map(Value::as_object_mut).find(|p| **p == main)
                        {
                            preset.insert("model".into(), saved["model"].clone());
                            if saved["effort"].is_null() {
                                preset.shift_remove("effort");
                            } else {
                                preset.insert("effort".into(), saved["effort"].clone());
                            }
                            mixdog_ai::effort::EffortAuto::carry_field_map(&saved, preset);
                        }
                    }
                    save_model_settings(agent, &saved, fast_capable);
                    Ok(())
                })
                .await
                .map_err(text)?;
        }
        if self.lease_holds(thread, follow.lease) {
            self.writer.set_route_state(thread, route);
            self.writer.refresh_route_effort(thread, Some(meta), true, follow.lease).await.map_err(port)?;
            self.session.follow(thread, &follow).await.map_err(port)?;
        }
        Ok(())
    }

    /// `setEffort(value, { sessionOnly })`: the live route afterwards.
    pub async fn set_effort(&self, thread: &ThreadId, value: &Value, session_only: bool) -> Result<Value, String> {
        let normalized = normalize_effort_input(Some(value))?;
        let implied = mixdog_ai::effort::EffortAuto::implied_by_effort(Some(value));
        let lease = self.session.open_lease(thread, None);
        // An explicit level turns the route's Auto off; `"auto"` turns it on.
        let (mut route, compact_before_switch) = self.tuning_route(thread).await?;
        let (provider, model) = (clean(route.get("provider")), clean(route.get("model")));
        let params = route.get("modelParameters").cloned().unwrap_or(Value::Null);
        route.insert("effort".into(), normalized.clone().map_or(Value::Null, Value::from));
        if let Some(mode) = implied
            && let Some((base, meta)) = self.grouped_effort_base(&provider, &model, normalized.as_deref(), &params)
        {
            route.insert("model".into(), Value::from(base));
            mode.write_to(&mut route);
            let follow = FollowOptions {
                apply_to_current_session: true,
                switch_established: true,
                defer_until_next_turn: true,
                compact_before_switch,
                lease: Some(lease),
            };
            self.follow_effort_base(thread, &model, route, meta, session_only, follow).await?;
            return Ok(Value::Object(self.writer.route(thread)));
        }
        let meta = self.facts.model_meta(&provider, &model);
        if let Some(mode) = implied {
            // Auto asked of a model whose row offers none stays Manual, as the picker shows it.
            let offered = !matches!(mode, mixdog_ai::effort::EffortAuto::Auto)
                || selection_auto_effort_capable(|| self.facts.auto_effort_capable(&provider, &model, &meta, &params));
            if offered { mode } else { mixdog_ai::effort::EffortAuto::Manual }.write_to(&mut route);
        }
        self.writer.set_route_state(thread, route);
        let route = self.writer.route(thread);
        let fast_capable = selection_fast_capable(Some(&meta), || {
            let fast = route.get("fast") == Some(&Value::Bool(true));
            let effort = self.resolved_effort(&provider, &model, normalized.as_deref(), &meta, fast, &params);
            self.facts.fast_capable(&provider, &meta, effort.as_deref(), &params)
        });
        self.commit_route_tuning(thread, fast_capable, meta, session_only).await?;
        Ok(Value::Object(self.writer.route(thread)))
    }
}
