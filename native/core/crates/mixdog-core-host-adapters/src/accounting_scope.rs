//! `AccountingDeps`: what the accounting of a provider send reads that is not the send
//! ([`accounting_deps`]), and the scope of a send over the session directory.
//!
//! Node's `accountProviderSend` (`usage-accounting.mjs:55-79`) reads the send's `opts.session`:
//!
//! - `sessionId = opts.usageSessionId || opts.sessionId || opts.session.id`;
//! - `sourceType = opts.sourceType || opts.requestKind || session.sourceType || ''`: a title or a summary that names its session
//!   is told apart from the session's own requests (Node had the session's first);
//! - the owner = `session.ownerSessionId || session.parentSessionId`, else that of the session the request states ([`spend_owner`]);
//! - the route-fallback primary = `session.routeFallbackPrimary` while `session.provider` is the
//!   provider the send goes to.

use std::sync::Arc;

use mixdog_ai::accounts::AccountStore;
use mixdog_ai::catalog::CatalogPricing;
use mixdog_ai::oauth::CredentialIo;
use mixdog_ai::registry::accounted::{AccountingDeps, Scope, SendScope};
use mixdog_ai::registry::accounting::{ShareTag, UsageRow, UsageSink};
use mixdog_core_api::domain::provider::{ModelRequest, RequestOptions};
use mixdog_core_base::rooms::ids::agent_id_of_home_session;
use mixdog_core_base::rooms::ids::room_member_of_session;
use mixdog_ledger::append::UsageRecord;
use mixdog_ledger::writer::UsageWriter;
use mixdog_store::schema::record::Header;
use serde_json::Value;

use super::process::{ProcessServices, SessionHeaders};

/// The text of a header field when it is a non-empty string (JS truthiness of a string).
fn text(header: &Header, key: &str) -> Option<String> {
    header.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned)
}

fn owner_of(header: &Header) -> Option<String> {
    text(header, "ownerSessionId").or_else(|| text(header, "parentSessionId"))
}

/// The session that owns what `session` had others spend: its own owner when another session runs it, as that one owns
/// every agent it spawned, else itself.
pub fn spend_owner(sessions: &dyn SessionHeaders, session: &str) -> String {
    sessions.header(session).as_deref().and_then(owner_of).unwrap_or_else(|| session.to_owned())
}

/// The agent whose work a session with `header` is, for the shared statistics; none for a bot's.
pub fn role_of(header: &Header) -> Option<String> {
    let is = |key: &str, value: &str| header.get(key).and_then(Value::as_str) == Some(value);
    let agent = text(header, "agent")?;
    let id = text(header, "id").unwrap_or_default();
    // Mixy's chats, rooms and runs carry the Lead's id, and are not the Lead's work.
    let bot = || {
        agent_id_of_home_session(&id).is_some()
            || room_member_of_session(&id).is_some()
            || text(header, "sourceName").is_some_and(|name| name.starts_with("agent:"))
    };
    let counts = if agent == "lead" { is("sourceType", "lead") && !is("owner", "agent") && !bot() } else { is("owner", "agent") };
    counts.then_some(agent)
}

/// What the shared statistics count a send by: the agent it runs for, its effort and its task. None for a send that is
/// nobody's work (a title, a summary by the session's own model) and for a bot's; whose agent is not a built-in one, or whose
/// model nobody knows, is told where the day is summed.
fn share_tag(header: Option<&Header>, options: &RequestOptions) -> Option<ShareTag> {
    // These run without a turn of their own, and state their task.
    let helper = match (options.request_kind.as_deref(), options.source_type.as_deref()) {
        (None, Some("explore")) => Some("explore"),
        (None, Some("native-web-search")) => Some("web-search"),
        // Of the summaries, those by the Maintainer's own model alone.
        (Some("compaction"), _) if options.usage_task_id.is_some() => Some("maintainer"),
        _ => None,
    };
    let (role, auto, turn) = if let Some(helper) = helper {
        (helper.to_owned(), false, options.usage_task_id.clone().unwrap_or_default())
    } else {
        let turn = options.thread.as_ref().filter(|_| options.request_kind.is_none())?.turn.as_ref()?;
        (role_of(header?)?, options.effort_auto, turn.to_string())
    };
    // A turn's later steps may run at another effort than its first, which its cached start still names.
    let effort = options.effort_projection.as_ref().map(|projection| projection.running()).or(options.effort.as_deref());
    Some(ShareTag { role, effort: effort.unwrap_or_default().to_owned(), auto, turn, ..ShareTag::default() })
}

/// The scope of a send, read from the header of the session it runs for.
pub struct HeaderScope {
    sessions: Arc<dyn SessionHeaders>,
}

impl HeaderScope {
    pub fn new(sessions: Arc<dyn SessionHeaders>) -> Self {
        Self { sessions }
    }
}

impl SendScope for HeaderScope {
    fn of(&self, provider: &str, request: &ModelRequest) -> Scope {
        let options = &request.options;
        // `opts.session`: the session the spend belongs to, which a Codex request's `session_id` (its wire id) does not name.
        let header = options.usage_session_id.as_deref().or(options.session_id.as_deref()).and_then(|id| self.sessions.header(id));
        let header = header.as_deref();
        let from_header = |key: &str| header.and_then(|h| text(h, key));
        let primary = header.filter(|h| text(h, "provider").as_deref() == Some(provider)).and_then(|h| h.get("routeFallbackPrimary")).and_then(|primary| {
            let name = primary.get("provider").and_then(Value::as_str).filter(|s| !s.is_empty())?;
            let model = primary.get("model").and_then(Value::as_str).unwrap_or_default();
            Some((name.to_owned(), model.to_owned()))
        });
        let session_id = options
            .usage_session_id
            .clone()
            .filter(|s| !s.is_empty())
            .or_else(|| options.session_id.clone().filter(|s| !s.is_empty()))
            .or_else(|| from_header("id"));
        let share = mixdog_rt::uses::offered().then(|| share_tag(header, options)).flatten();
        Scope {
            share: share.map(|share| ShareTag { thread: session_id.clone().unwrap_or_default(), ..share }),
            session_id,
            source_type: [&options.source_type, &options.request_kind]
                .into_iter()
                .find_map(|stated| stated.clone().filter(|s| !s.is_empty()))
                .or_else(|| from_header("sourceType"))
                .unwrap_or_default(),
            owner_session_id: header.and_then(owner_of).or_else(|| {
                let stated = options.usage_owner_session_id.as_deref().filter(|s| !s.is_empty())?;
                Some(spend_owner(self.sessions.as_ref(), stated))
            }),
            primary,
        }
    }
}

/// The ledger's queue: a [`UsageRow`] is the ledger's `UsageRecord` (`recordQueued`).
pub struct LedgerSink(pub Arc<UsageWriter>);

#[async_trait::async_trait]
impl UsageSink for LedgerSink {
    async fn record_queued(&self, row: UsageRow) -> Result<(), String> {
        let record: UsageRecord = serde_json::from_value(serde_json::to_value(&row).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        self.0.record_queued(record).await.map_err(|e| e.to_string())
    }
}

/// The single constructor: pricing over the catalog, the ledger read per send, the scope over the
/// session directory, and the account of an account provider.
pub fn accounting_deps(p: &ProcessServices) -> AccountingDeps {
    let io = CredentialIo { read: p.lanes.interactive_io, write: p.lanes.durability_io };
    let mut deps = AccountingDeps::new(Arc::new(CatalogPricing(p.catalog.clone())), p.ledger.clone());
    deps.scope = Arc::new(HeaderScope::new(p.sessions.clone()));
    deps.account = Arc::new(AccountStore::new(p.plugin_data.clone(), io));
    deps
}

#[cfg(test)]
mod tests {
    use mixdog_core_api::domain::provider::{EffortProjection, RequestThread};
    use serde_json::json;

    use super::*;

    fn role(header: Value, change: impl FnOnce(&mut RequestOptions)) -> Option<String> {
        let mut options = RequestOptions {
            session_id: Some("sess_1".into()),
            thread: Some(RequestThread { id: "sess_1".into(), window: 0, turn: Some("turn_1".into()), turn_started_at_ms: None }),
            ..RequestOptions::default()
        };
        change(&mut options);
        share_tag(header.as_object(), &options).map(|tag| if tag.auto { format!("{} auto", tag.role) } else { tag.role })
    }

    #[test]
    fn only_the_work_of_an_agent_is_tagged_for_the_statistics() {
        let lead = json!({ "id": "sess_1", "agent": "lead", "owner": "user", "sourceType": "lead" });
        let worker = json!({ "id": "sess_2", "agent": "worker", "owner": "agent", "sourceType": "agent" });
        assert_eq!(role(lead.clone(), |_| {}).as_deref(), Some("lead"));
        assert_eq!(role(worker.clone(), |_| {}).as_deref(), Some("worker"));
        // The adjustment may be off for the whole app, whatever the session's own choice.
        let wanted = json!({ "agent": "worker", "owner": "agent", "effortAuto": true });
        assert_eq!(role(wanted.clone(), |_| {}).as_deref(), Some("worker"));
        assert_eq!(role(wanted, |options| options.effort_auto = true).as_deref(), Some("worker auto"));
        assert_eq!(role(Value::Null, |options| (options.thread, options.source_type) = (None, Some("explore".into()))).as_deref(), Some("explore"));
        assert_eq!(
            role(Value::Null, |options| (options.thread, options.source_type) = (None, Some("native-web-search".into()))).as_deref(),
            Some("web-search")
        );

        let helper = |source: Option<&str>, kind: Option<&str>| RequestOptions {
            session_id: Some("sess_1:of-its-own".into()),
            usage_task_id: Some("errand-1".into()),
            source_type: source.map(str::to_owned),
            request_kind: kind.map(str::to_owned),
            ..RequestOptions::default()
        };
        for (options, role) in [
            (helper(Some("explore"), None), "explore"),
            (helper(Some("native-web-search"), None), "web-search"),
            (helper(None, Some("compaction")), "maintainer"),
        ] {
            assert_eq!(share_tag(lead.as_object(), &options).map(|tag| (tag.role, tag.turn)), Some((role.to_owned(), "errand-1".to_owned())));
        }

        for kind in ["compaction", "title"] {
            assert_eq!(role(lead.clone(), |options| options.request_kind = Some(kind.into())), None, "by the session's own model it is nobody's work");
        }
        assert_eq!(role(lead.clone(), |options| options.thread = None), None);
        let with = |key: &str, value: String| {
            let mut header = lead.clone();
            header[key] = value.into();
            header
        };
        assert_eq!(role(with("id", mixdog_core_base::rooms::ids::agent_home_session_id("mixy").unwrap()), |_| {}), None);
        assert_eq!(role(with("sourceName", "agent:mixy".into()), |_| {}), None);
        assert_eq!(role(json!({ "id": "sess_3", "agent": "worker", "owner": "user" }), |_| {}), None);
    }

    #[test]
    fn a_later_step_is_tagged_with_the_effort_it_runs_at() {
        let header = json!({ "id": "sess_1", "agent": "lead", "owner": "user", "sourceType": "lead" });
        let effort = |updates: &[(usize, &str)]| {
            let updates = updates.iter().map(|(at, effort)| (*at, (*effort).to_owned())).collect();
            let options = RequestOptions {
                thread: Some(RequestThread { id: "sess_1".into(), window: 0, turn: Some("turn_1".into()), turn_started_at_ms: None }),
                effort: Some("low".into()),
                effort_projection: Some(EffortProjection { initial_effort: "medium".into(), updates }),
                ..RequestOptions::default()
            };
            share_tag(header.as_object(), &options).unwrap().effort
        };
        assert_eq!([effort(&[]), effort(&[(3, "high"), (7, "max")])], ["medium", "max"]);
    }
}
