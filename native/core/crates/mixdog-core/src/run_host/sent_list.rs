//! The tool list and prompt a conversation was sent, held as they were sent while the provider's cache of them can be alive.
//!
//! The stored `tools` and system blocks stay; how they differ from what the core serves now is recorded on the header
//! ([`TOOL_LIST_OWED`]) and told to the model once through the deferred-tool delta. The per-call gate judges by the live
//! state, whatever the list says. The current list goes in where the cache is lost anyway (`LeadSurfaceHost::fold_prompt`).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use mixdog_agent::env::Clock;
use mixdog_ai::accounts::rotation::SendContext;
use mixdog_ai::providers::action_input::{advertise_action_input_union, registered_action_input_union};
use mixdog_ai::warmer::Warmer;
use mixdog_ai::warmer::gate::AccountGate;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_ports::ports::memory_source::ThreadMessages;
use mixdog_core_session::session::thread_switches::{PREFIX_SENT_AT, TOOL_LIST_OWED, merge_deferred_delta, note_changed_tools, retain_changed_tools};
use mixdog_store::schema::record::Header;
use serde_json::{Map, Value, json};
use sha2::{Digest as _, Sha256};

use super::session_cache_opts::written_prefix_lapsed;
use super::session_tools::BRIDGE;
use super::tool_availability::Moved;
use super::tool_exposure::{TOOL_EXPOSURE_BRIDGE, header_exposure, native_provider_family, tool_exposure_mode_for_provider};
use super::tool_surface::{SurfaceHost, clean, parse_tool_selection, tool_name};

/// When the session last moved to another route: what was sent before it is cached nowhere the next request reads.
pub(super) const ROUTE_CHANGED_AT: &str = "routeChangedAt";

/// Raised by a build whose instructions or tool texts carry a safety fix: a prompt written under a lower revision is
/// rewritten at its next turn whatever its cache is worth.
const PREFIX_SAFETY_REVISION: u64 = 0;
const SAFETY_KEY: &str = "prefixSafetyRevision";

/// Header: the app version whose texts and definitions the conversation leads with.
const FRONT_BUILD: &str = "frontBuild";
/// Header: when what the conversation leads with was first seen to differ from what the core would send now.
pub(super) const FRONT_HELD_SINCE: &str = "frontHeldSince";
/// A front that differs is held no longer than this, however warm its cache is kept.
const HOLD_LIMIT_MS: f64 = 7.0 * 24.0 * 3_600_000.0;

const CHANGED: &str = "changed";
const OFF: &str = "off";
const UNTOLD: &str = "untold";

/// What the header alone does not tell of the cache its last request left.
#[async_trait]
pub trait SentPrefix: Send + Sync + 'static {
    fn now_ms(&self) -> i64;
    /// Whether the route's own cache lifetime ran out since the prefix was last read.
    fn lapsed(&self, header: &Header) -> bool;
    /// Whether the next send would go to another account than the one that served the last answer.
    async fn account_moved(&self, _thread: &ThreadId, _header: &Header) -> bool {
        false
    }
}

/// When the prefix the session leads with was last sent: by itself, else by the conversation it was forked from, else as a
/// model's first streamed event tells (`lastHeartbeatAt`) of a request whose turn was stopped before it reported its usage.
fn sent_at(header: &Header) -> Option<f64> {
    ["lastProviderSendAt", PREFIX_SENT_AT, "lastHeartbeatAt"]
        .into_iter()
        .map(|key| mixdog_js::to_number_of(header.get(key)))
        .find(|at| at.is_finite() && *at > 0.0)
}

pub(super) fn was_sent(header: &Header) -> bool {
    sent_at(header).is_some()
}

/// [`SentPrefix`] by a clock and the header's own last send.
pub struct ByLastSend(pub Arc<dyn Clock>);

fn lapsed_at(header: &Header, now_ms: i64, warmed_at: Option<u64>, uncached: bool) -> bool {
    sent_at(header).is_some_and(|sent| written_prefix_lapsed(header, sent, now_ms.max(0) as u64, warmed_at, uncached))
}

impl SentPrefix for ByLastSend {
    fn now_ms(&self) -> i64 {
        self.0.now_ms()
    }
    fn lapsed(&self, header: &Header) -> bool {
        lapsed_at(header, self.0.now_ms(), None, false)
    }
}

/// [`SentPrefix`] of the running host: the warm chain's reads count as the session's sends do, and the accounts are the
/// rotation's.
pub struct WrittenPrefix {
    pub clock: Arc<dyn Clock>,
    pub warmer: Arc<Warmer>,
    pub messages: Arc<dyn ThreadMessages>,
    pub accounts: Arc<AccountGate>,
    /// Whether the catalog states that a provider's model caches no prompt.
    pub uncached: Arc<dyn Fn(&str, &str) -> bool + Send + Sync>,
}

/// The account a stored answer of `provider` was served by.
fn served_account<'a>(row: &'a Value, provider: &str) -> Option<&'a str> {
    let routing = row.pointer("/providerMetadata/accountRouting")?;
    (routing.get("provider").and_then(Value::as_str) == Some(provider)).then(|| routing.get("accountId").and_then(Value::as_str)).flatten()
}

#[async_trait]
impl SentPrefix for WrittenPrefix {
    fn now_ms(&self) -> i64 {
        self.clock.now_ms()
    }

    fn lapsed(&self, header: &Header) -> bool {
        let uncached = (self.uncached)(&clean(header.get("provider")), &clean(header.get("model")));
        lapsed_at(header, self.clock.now_ms(), super::run_seams::warmed_at(&self.warmer, header), uncached)
    }

    async fn account_moved(&self, thread: &ThreadId, header: &Header) -> bool {
        let provider = clean(header.get("provider"));
        let served = |row: &Value| served_account(row, &provider).is_some();
        let Ok(rows) = self.messages.messages_until(thread, &served).await else { return false };
        let Some(account) = rows.iter().rev().find_map(|row| served_account(row, &provider)) else { return false };
        let ctx = SendContext {
            model: clean(header.get("model")),
            session_id: Some(thread.as_str().to_owned()),
            bound_hint: Some(account.to_owned()),
            cancel: tokio_util::sync::CancellationToken::new(),
            implicit_plan_usage: None,
            plan_meters_apply: self.accounts.scope.plan_meters_apply(&provider).await,
            account_pin: Some(clean(header.get("account"))).filter(|pin| !pin.is_empty()),
        };
        matches!(self.accounts.rotation.peeked_planned_account_id(&provider, &ctx).await, Ok(Some(Some(planned))) if planned != account)
    }
}

/// A compaction whose fold is still owed: its write marked the header (`compactionFoldPending`), and one made outside a turn
/// parked its intent for the next send (`COLD_INTENTS` of `agent-profile-fold.mjs`). A running turn's compaction is folded
/// by that turn (`FoldPoint::Compacted`), which clears the mark; a turn that ended before its fold leaves it here.
pub(super) fn compaction_unsent(header: &Header) -> bool {
    header.get("compactionFoldPending") == Some(&Value::Bool(true))
        || matches!(header.get("pendingCacheBreakIntent").and_then(Value::as_str), Some("post_turn_compaction" | "manual_compaction"))
}

fn safe_at(header: &Header, revision: u64) -> bool {
    revision == 0 || header.get(SAFETY_KEY).and_then(Value::as_u64).is_some_and(|written| written >= revision)
}

/// Whether the prompt was written with every safety fix of this build.
pub(super) fn safe(header: &Header) -> bool {
    safe_at(header, PREFIX_SAFETY_REVISION)
}

fn stamp_safety_at(header: &mut Header, revision: u64) {
    if !safe_at(header, revision) {
        header.insert(SAFETY_KEY.to_owned(), json!(revision));
    }
}

/// Marks `header` as leading with what this build composes now.
pub(super) fn stamp_front(header: &mut Header) {
    stamp_safety_at(header, PREFIX_SAFETY_REVISION);
    header.insert(FRONT_BUILD.to_owned(), json!(mixdog_rt::app_version()));
    header.shift_remove(FRONT_HELD_SINCE);
    keep_input_unions(header);
}

fn held_since(header: &Header) -> Option<f64> {
    header.get(FRONT_HELD_SINCE).and_then(Value::as_f64)
}

/// What the held front of `header` differs in: the tools, the prompt's settings, or only the build that composed it.
pub(super) fn difference(header: &Header) -> Option<&'static str> {
    if owed(header) {
        Some("tools")
    } else if header.get("promptFoldPending") == Some(&Value::Bool(true)) {
        Some("prompt")
    } else {
        (header.get(FRONT_BUILD).and_then(Value::as_str) != Some(mixdog_rt::app_version())).then_some("build")
    }
}

/// Notes when the front was first seen to differ; later differences and requests leave that time.
pub(super) fn note_difference(header: &mut Header, now: i64) {
    if difference(header).is_none() {
        header.shift_remove(FRONT_HELD_SINCE);
    } else if held_since(header).is_none() {
        header.insert(FRONT_HELD_SINCE.to_owned(), json!(now));
    }
}

fn built_by(header: &Header) -> &str {
    header.get(FRONT_BUILD).and_then(Value::as_str).unwrap_or("unrecorded")
}

/// The log's line of a front that began to differ between `before` and `after`.
pub(super) fn log_held(thread: &ThreadId, before: &Header, after: &Header) {
    if held_since(before).is_none()
        && held_since(after).is_some()
        && let Some(reason) = difference(after)
    {
        tracing::info!(thread = thread.as_str(), built_by = built_by(after), reason, "[prompt-front] held: it differs from the current one");
    }
}

/// The log's line of a front renewed for `reason`; `before` is the header that held it.
pub(super) fn log_renewed(thread: &ThreadId, before: &Header, reason: &str, now: i64) {
    let held_ms = held_since(before).map_or(0, |since| (now - since as i64).max(0));
    tracing::info!(thread = thread.as_str(), built_by = built_by(before), held_ms, reason, "[prompt-front] renewed");
}

/// Whether the route the front was last sent on was left since: the one the session stands on holds nothing of it.
pub(super) fn route_left(header: &Header) -> bool {
    sent_at(header).is_some_and(|sent| mixdog_js::to_number_of(header.get(ROUTE_CHANGED_AT)) >= sent)
}

/// Why a running turn writes its front anew.
pub(super) fn lost_in_turn(header: &Header) -> &'static str {
    if compaction_unsent(header) {
        "compaction"
    } else if route_left(header) {
        "route"
    } else {
        "account"
    }
}

/// Why the provider holds nothing worth keeping of the prefix the session was last sent with; `None` while it can: sent on
/// this route, not compacted away since, its lifetime not over. A prefix that must not be sent again ([`safe`]) or has
/// differed for [`HOLD_LIMIT_MS`] is worth nothing.
pub(super) fn lost(header: &Header, prefix: &dyn SentPrefix) -> Option<&'static str> {
    if compaction_unsent(header) {
        return Some("compaction");
    }
    if !safe(header) {
        return Some("safety");
    }
    if !was_sent(header) {
        return Some(UNSENT);
    }
    if route_left(header) {
        return Some("route");
    }
    if prefix.lapsed(header) {
        return Some("expired");
    }
    held_since(header).is_some_and(|since| prefix.now_ms() as f64 - since >= HOLD_LIMIT_MS).then_some("limit")
}

pub(super) const UNSENT: &str = "unsent";

pub(super) fn alive(header: &Header, prefix: &dyn SentPrefix) -> bool {
    lost(header, prefix).is_none()
}

/// [`alive`] between the requests of one running turn: time, which the start of the turn judged, moves nothing there.
pub(super) fn stands_in_turn(header: &Header) -> bool {
    was_sent(header) && safe(header) && !compaction_unsent(header)
}

/// Whether this build cannot serve the stored list at all, so it is rebuilt whatever its cache is worth: a list of another
/// exposure than the route's (its calls would not resolve), a bridge without its two tools (no deferred tool could be
/// reached), and a tool the build lacks whose entry holds no schema to list it with.
pub(super) fn unservable(header: &Header, host: &dyn SurfaceHost) -> bool {
    let Some(exposure) = header_exposure(header) else { return false };
    let provider = header.get("provider").and_then(Value::as_str).unwrap_or_default();
    if exposure != tool_exposure_mode_for_provider(provider, header.get("wireRoute")) {
        return true;
    }
    let tools = entries(header, "tools");
    let lists = |name: &str| tools.iter().any(|tool| tool_name(tool) == name);
    (exposure == TOOL_EXPOSURE_BRIDGE && !tools.is_empty() && !BRIDGE.into_iter().all(lists))
        || tools.iter().any(|tool| {
            let name = tool_name(tool);
            !name.starts_with("mcp__") && !host.defined(&name) && tool.get("inputSchema").is_none()
        })
}

fn entries<'a>(header: &'a Header, key: &str) -> &'a [Value] {
    header.get(key).and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

/// The definition a model reads, as one hash: the serialized schema, whose key order is part of the request's bytes. A freeform
/// grammar counts only where both sides hold one (`other`): an entry stored before it was recorded says nothing of it.
fn differs(entry: &Value, other: &Value) -> bool {
    let grammar = |doc: &Value| doc.get("freeform").map(|grammar| (grammar.to_string(), clean(doc.get("freeformDescription"))));
    digest(entry) != digest(other) || matches!((grammar(entry), grammar(other)), (Some(a), Some(b)) if a != b)
}

fn digest(doc: &Value) -> String {
    let mut hash = Sha256::new();
    hash.update(doc.get("description").and_then(Value::as_str).unwrap_or_default());
    hash.update("\0");
    hash.update(doc.get("inputSchema").map(Value::to_string).unwrap_or_default());
    hash.finalize().iter().take(12).map(|byte| format!("{byte:02x}")).collect()
}

/// Whether the sent list differs from what is served now, a tool switched on or off by `harness.json` included.
pub(super) fn owed(header: &Header) -> bool {
    header.get(TOOL_LIST_OWED).is_some_and(Value::is_object) || header.get("harnessFoldPending") == Some(&Value::Bool(true))
}

/// The nested per-action inputs behind the flat schemas the session holds. A provider that takes them is sent them in the flat
/// schema's place, and a build that changed the tool no longer knows the ones its predecessor sent.
const INPUT_UNIONS: &str = "actionInputUnions";

pub(super) fn register_input_unions(header: &Header) {
    for nested in entries(header, INPUT_UNIONS) {
        advertise_action_input_union(nested);
    }
}

fn keep_input_unions(header: &mut Header) {
    register_input_unions(header);
    let mut unions: Vec<Value> = Vec::new();
    for tool in ["tools", "deferredToolCatalog", "deferredLateToolCatalog"].into_iter().flat_map(|key| entries(header, key)) {
        if let Some(nested) = tool.get("inputSchema").and_then(registered_action_input_union).filter(|nested| !unions.contains(nested)) {
            unions.push(nested);
        }
    }
    if unions.is_empty() {
        header.shift_remove(INPUT_UNIONS);
    } else {
        header.insert(INPUT_UNIONS.to_owned(), Value::Array(unions));
    }
}

/// The recorded difference: `changed` names each tool whose definition the model holds is out of date, with the hash of the
/// current one; `off` the listed tools a call is refused for.
#[derive(Default)]
struct Facts {
    changed: Map<String, Value>,
    off: Vec<String>,
    /// The model was not told, or what told it was taken back.
    untold: bool,
}

impl Facts {
    fn of(header: &Header) -> Self {
        let held = header.get(TOOL_LIST_OWED);
        let part = |key: &str| held.and_then(|held| held.get(key));
        Self {
            changed: part(CHANGED).and_then(Value::as_object).cloned().unwrap_or_default(),
            off: part(OFF).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect(),
            untold: part(UNTOLD) == Some(&Value::Bool(true)),
        }
    }

    fn write(self, header: &mut Header) {
        if self.changed.is_empty() && self.off.is_empty() {
            header.shift_remove(TOOL_LIST_OWED);
            return;
        }
        let mut held = json!({ CHANGED: self.changed, OFF: self.off });
        if self.untold {
            held[UNTOLD] = json!(true);
        }
        header.insert(TOOL_LIST_OWED.to_owned(), held);
    }
}

/// Whether the definitions of deferred tools ride the request itself, so one that was sent is held as the list is.
fn deferred_on_the_wire(header: &Header) -> bool {
    header.get("deferredNativeTools") == Some(&Value::Bool(true))
        && native_provider_family(&clean(header.get("provider")), header.get("wireRoute")) == "anthropic"
}

fn set_late(header: &mut Header, doc: &Value) {
    let late = header.entry("deferredLateToolCatalog").or_insert_with(|| json!([]));
    let Some(late) = late.as_array_mut() else { return };
    match late.iter_mut().find(|entry| tool_name(entry) == tool_name(doc)) {
        Some(entry) => *entry = doc.clone(),
        None => late.push(doc.clone()),
    }
}

/// What [`stage`] compares a sent list with.
pub(super) struct Served<'a> {
    /// The definitions a session of this kind is given now, MCP tools aside (`mcp_fold` follows those).
    pub current: &'a [Value],
    /// Whether a call of this listed tool is refused now.
    pub off: &'a dyn Fn(&Value) -> bool,
    /// Whether the catalog's tool was closed already when the model was given the list.
    pub closed_before: &'a dyn Fn(&Value) -> bool,
    /// The session may have missed tools of a newer build or a wider mode: one it holds nowhere is offered as deferred.
    pub offer_new: bool,
    /// The model reads the sent list for a while yet: it is told. Otherwise the current list goes in with this turn.
    pub tell: bool,
    /// What the gates' own step told already.
    pub reported: Option<&'a Moved>,
    /// The tools the session was denied before this turn: the model learned of those when they closed.
    pub denied_before: &'a [String],
}

/// Records how the sent list differs from what is served now and tells the model what it was not told yet.
pub(super) fn stage(header: &mut Header, served: &Served<'_>, now: i64) {
    let held = Facts::of(header);
    let first = !header.contains_key(TOOL_LIST_OWED);
    let current: HashMap<String, &Value> = served.current.iter().map(|doc| (tool_name(doc), doc)).collect();
    let on_the_wire = deferred_on_the_wire(header);
    let bridge = header.get("toolExposureMode").and_then(Value::as_str) == Some(TOOL_EXPOSURE_BRIDGE);
    let loaded: HashSet<String> =
        ["deferredCallableTools", "deferredDiscoveredTools"].into_iter().flat_map(|key| parse_tool_selection(header.get(key))).collect();
    let mut next = Facts { untold: !served.tell, ..Facts::default() };
    let listed: HashSet<String> = entries(header, "tools").iter().map(tool_name).collect();
    for tool in entries(header, "tools") {
        let name = tool_name(tool);
        if (served.off)(tool) {
            next.off.push(name);
        } else if name.starts_with("mcp__") {
            if let Some(known) = held.changed.get(&name) {
                next.changed.insert(name, known.clone());
            }
        } else if let Some(doc) = current.get(&name).filter(|doc| differs(tool, doc)) {
            next.changed.insert(name, json!(digest(doc)));
        }
    }
    let mut held_names = listed.clone();
    let mut refreshed: Vec<&Value> = Vec::new();
    for tool in entries(header, "deferredToolCatalog").iter().chain(entries(header, "deferredLateToolCatalog")) {
        let name = tool_name(tool);
        if !held_names.insert(name.clone()) {
            continue;
        }
        if (served.off)(tool) {
            if !(served.closed_before)(tool) {
                next.off.push(name);
            }
            continue;
        }
        if name.starts_with("mcp__") {
            if let Some(known) = held.changed.get(&name) {
                next.changed.insert(name, known.clone());
            }
            continue;
        }
        let Some(doc) = current.get(&name) else { continue };
        let hash = json!(digest(doc));
        if differs(tool, doc) || held.changed.get(&name) == Some(&hash) {
            next.changed.insert(name, hash);
            if !on_the_wire {
                refreshed.push(doc);
            }
        }
    }
    let mut added: Vec<(String, String)> = Vec::new();
    if served.offer_new {
        for doc in served.current {
            let name = tool_name(doc);
            if name.is_empty() || BRIDGE.contains(&name.as_str()) || held_names.contains(&name) || (served.off)(doc) {
                continue;
            }
            refreshed.push(doc);
            added.push((name, clean(doc.get("description"))));
        }
    }
    let grammars: Vec<(usize, &Value)> = entries(header, "tools")
        .iter()
        .enumerate()
        .filter(|(_, tool)| tool.get("freeform").is_none())
        .filter_map(|(at, tool)| Some((at, *current.get(&tool_name(tool)).filter(|doc| doc.get("freeform").is_some())?)))
        .collect();
    if let Some(Value::Array(tools)) = header.get_mut("tools") {
        for (at, doc) in grammars {
            for key in ["freeformDescription", "freeform"] {
                tools[at][key] = doc[key].clone();
            }
        }
    }
    for doc in refreshed {
        set_late(header, doc);
    }
    retain_changed_tools(header, &|name| next.changed.contains_key(name));
    if served.tell {
        let known = |name: &str, hash: &Value| !held.untold && held.changed.get(name) == Some(hash);
        let changed: Vec<String> = next
            .changed
            .iter()
            .filter(|(name, hash)| (bridge || listed.contains(*name) || loaded.contains(*name)) && !known(name, hash))
            .map(|(name, _)| name.clone())
            .collect();
        let reported = |names: fn(&Moved) -> &Vec<String>, name: &str| served.reported.is_some_and(|moved| names(moved).iter().any(|told| told == name));
        let denied = |name: &str| first && served.denied_before.iter().any(|denied| denied.eq_ignore_ascii_case(name));
        let removed: Vec<String> = next
            .off
            .iter()
            .filter(|name| (held.untold || !held.off.contains(name)) && !reported(|moved| &moved.removed, name) && !denied(name))
            .cloned()
            .collect();
        for name in held.off.iter().filter(|name| !held.untold && held_names.contains(*name) && !next.off.contains(name)) {
            if !reported(|moved| &moved.added, name) {
                added.push((name.clone(), String::new()));
            }
        }
        if !added.is_empty() || !removed.is_empty() {
            merge_deferred_delta(header, &added, &removed, now);
        }
        note_changed_tools(header, &changed, now);
    }
    next.write(header);
    keep_input_unions(header);
    note_difference(header, now);
}

/// The connected servers' `live` definitions against those the session holds (`shown`): which the model's copy of is out of
/// date, told once. A session whose list is not held (`!hold`) owes nothing for them.
pub(super) fn stage_mcp(header: &mut Header, shown: &[(Value, &Value)], hold: bool, seen: &dyn Fn(&str) -> bool, now: i64) {
    let mut facts = Facts::of(header);
    let mut told: Vec<String> = Vec::new();
    for (entry, live) in shown {
        let name = tool_name(live);
        let hash = json!(digest(live));
        if !hold {
            facts.changed.shift_remove(&name);
        } else if differs(entry, live) {
            if facts.changed.insert(name.clone(), hash.clone()) != Some(hash) && seen(&name) {
                told.push(name);
            }
        } else if facts.changed.get(&name).is_some_and(|known| *known != hash) || entries(header, "tools").iter().any(|tool| tool_name(tool) == name) {
            facts.changed.shift_remove(&name);
        }
    }
    let names: HashSet<String> = facts.changed.iter().map(|(name, _)| name.clone()).collect();
    if facts.changed.is_empty() && facts.off.is_empty() && !header.contains_key(TOOL_LIST_OWED) {
        return;
    }
    facts.write(header);
    retain_changed_tools(header, &|name| names.contains(name));
    note_changed_tools(header, &told, now);
}

/// The stored definitions as they are served now: a built-in's of `current`, a connected server's of `mcp`. A tool neither has
/// keeps its entry.
pub(super) fn refresh(session: &mut Value, current: &[Value], mcp: &[Value]) {
    for key in ["tools", "deferredToolCatalog", "deferredLateToolCatalog"] {
        let Some(Value::Array(tools)) = session.get_mut(key) else { continue };
        for tool in tools {
            let name = tool_name(tool);
            let source = if name.starts_with("mcp__") { mcp } else { current };
            if let Some(doc) = source.iter().find(|doc| tool_name(doc) == name).filter(|doc| differs(tool, doc)) {
                *tool = doc.clone();
            }
        }
    }
}

/// Drops from the pending delta what the list just folded says itself: every changed definition, an added tool it defines and
/// a built-in's removal it no longer shows. A server's tool that left is still told: its server's other tools may stand.
pub(super) fn drop_told_by_list(header: &mut Header) {
    let names = |key: &str| -> HashSet<String> { entries(header, key).iter().map(tool_name).collect() };
    let listed = names("tools");
    let held: HashSet<String> = [names("deferredToolCatalog"), names("deferredLateToolCatalog"), listed.clone()].into_iter().flatten().collect();
    retain_changed_tools(header, &|_| false);
    let Some(Value::Object(delta)) = header.get_mut("pendingDeferredToolDelta") else { return };
    if let Some(Value::Array(added)) = delta.get_mut("added") {
        added.retain(|entry| !listed.contains(&tool_name(entry)));
    }
    if let Some(Value::Array(removed)) = delta.get_mut("removed") {
        removed.retain(|name| name.as_str().is_none_or(|name| name.starts_with("mcp__") || held.contains(name)));
    }
    if ["added", "removed", "changed"].into_iter().all(|key| delta.get(key).and_then(Value::as_array).is_none_or(Vec::is_empty)) {
        header.shift_remove("pendingDeferredToolDelta");
    }
}

#[cfg(test)]
mod tests {
    use mixdog_ai::providers::action_input::flatten_action_input_union;

    use super::*;

    #[test]
    fn a_prompt_written_before_a_safety_fix_is_worth_nothing() {
        let mut header = Header::new();
        assert!(safe_at(&header, 0));
        assert!(!safe_at(&header, 1));
        header.insert(SAFETY_KEY.into(), json!(1));
        assert!(safe_at(&header, 1) && !safe_at(&header, 2));
        stamp_safety_at(&mut header, 2);
        assert_eq!(header[SAFETY_KEY], json!(2));
        stamp_safety_at(&mut header, 1);
        assert_eq!(header[SAFETY_KEY], json!(2), "a newer build's stamp is kept");
    }

    /// Hours since the last request, on routes whose caches state no lifetime of their own.
    #[test]
    fn a_prefix_nothing_reads_for_a_day_is_gone_on_every_route() {
        struct At(i64);
        impl Clock for At {
            fn now_ms(&self) -> i64 {
                self.0
            }
        }
        const HOUR: i64 = 3_600_000;
        for provider in ["openai-oauth", "xai", "gemini", "deepseek", "openrouter", "local"] {
            let mut header = Header::new();
            header.insert("provider".into(), json!(provider));
            header.insert("lastProviderSendAt".into(), json!(HOUR));
            let at = |hours: i64| ByLastSend(Arc::new(At(hours * HOUR)));
            assert_eq!(lost(&header, &at(25)), None, "{provider}");
            assert_eq!(lost(&header, &at(26)), Some("expired"), "{provider}");
        }
    }

    #[test]
    fn a_first_request_stopped_while_its_answer_streamed_counts_as_sent() {
        let mut header = Header::new();
        assert!(!was_sent(&header));
        header.insert("lastHeartbeatAt".into(), json!(5));
        assert!(was_sent(&header));
    }

    #[test]
    fn a_tools_nested_input_outlives_the_build_that_registered_it() {
        let nested = |field: &str| {
            json!({ "type": "object", "properties": {
                "action": { "type": "string", "enum": ["look"] },
                "input": { "type": "object", "anyOf": [{ "title": "look", "type": "object", "properties": { field: { "type": "string" } } }] },
            } })
        };
        let doc = |schema: &Value| json!({ "name": "screen", "description": "d", "inputSchema": schema });
        let mut header = Header::new();
        header.insert("tools".into(), json!([doc(&advertise_action_input_union(&nested("held")))]));
        keep_input_unions(&mut header);
        assert_eq!(header[INPUT_UNIONS], json!([nested("held")]));

        // Another build sent this one: nothing in this process registered it.
        let flat = flatten_action_input_union(&nested("older"));
        let mut stored = Header::new();
        stored.insert("tools".into(), json!([doc(&flat)]));
        stored.insert(INPUT_UNIONS.into(), json!([nested("older")]));
        assert!(registered_action_input_union(&flat).is_none());
        super::super::context_world::snapshot_tools(&stored, Vec::new(), Vec::new(), "anthropic");
        assert_eq!(registered_action_input_union(&flat), Some(nested("older")));
        stored.insert("tools".into(), json!([]));
        keep_input_unions(&mut stored);
        assert!(!stored.contains_key(INPUT_UNIONS));
    }

    #[test]
    fn a_route_change_ends_the_prefix_until_the_next_send() {
        struct Never;
        impl SentPrefix for Never {
            fn now_ms(&self) -> i64 {
                0
            }
            fn lapsed(&self, _: &Header) -> bool {
                false
            }
        }
        let header = |value: Value| value.as_object().expect("header").clone();
        assert!(!alive(&header(json!({})), &Never), "nothing was sent");
        assert!(alive(&header(json!({ "lastProviderSendAt": 10 })), &Never));
        assert!(!alive(&header(json!({ "lastProviderSendAt": 10, "routeChangedAt": 11 })), &Never));
        assert!(alive(&header(json!({ "lastProviderSendAt": 12, "routeChangedAt": 11 })), &Never));
        assert!(!alive(&header(json!({ "lastProviderSendAt": 10, "compactionFoldPending": true })), &Never));
    }
}
