//! The `agent/` methods of Mixy's identity: the persona and way-of-working files, the status
//! (`created`, name, face, home chat, route), the home route and the shared Lead appearance.
//! [`AgentService`](super::AgentService) claims the definition methods; these ten are this
//! service's. A mutation is one op (`opId`); a read answers at once.

use std::sync::Arc;

use async_trait::async_trait;
use mixdog_app_protocol::v2::params::AgentGetLeadAgentBodyParams;
use mixdog_app_protocol::v2::params::AgentGetLeadAppearanceParams;
use mixdog_app_protocol::v2::params::AgentGetLeadHomeRouteParams;
use mixdog_app_protocol::v2::params::AgentGetLeadPersonaParams;
use mixdog_app_protocol::v2::params::AgentGetLeadStatusParams;
use mixdog_core_api::CoreError;
use mixdog_core_api::CoreRequest;
use mixdog_core_api::DomainService;
use mixdog_core_api::Reply;
use mixdog_core_api::ids::ConnectionId;
use mixdog_core_api::ids::Method;
use mixdog_core_api::service::Admit;
use mixdog_core_base::support::OpScopes;
use mixdog_core_base::support::decode;
use mixdog_core_base::support::failed;
use mixdog_core_base::support::wrong_method;
use serde_json::Value;

use mixdog_core_base::rooms::ids::MIXY_AGENT_ID;

use super::AgentDefinitions;
use super::AgentHomeSessions;
use super::AgentsError;
use super::LeadStatus;
use super::lead::LeadAppearance;
use super::lead::PERSONA_FILE;

const DOMAIN: &str = "agent";

pub const LEAD_METHODS: &[&str] = &[
    "agent/getLeadPersona",
    "agent/getLeadAgentBody",
    "agent/getLeadStatus",
    "agent/getLeadHomeRoute",
    "agent/getLeadAppearance",
    "agent/saveLeadPersona",
    "agent/saveLeadAgentBody",
    "agent/setLeadCreated",
    "agent/saveLeadIdentity",
    "agent/setLeadAppearance",
];

pub struct LeadService {
    agents: Arc<AgentDefinitions>,
    appearance: LeadAppearance,
    ops: OpScopes,
}

/// The argument `key` as sent; an absent one is JavaScript's `undefined`, which every Node
/// function reads like `null`.
fn arg<'a>(req: &'a CoreRequest, key: &str) -> &'a Value {
    static ABSENT: Value = Value::Null;
    req.params.get(key).unwrap_or(&ABSENT)
}

fn refused(error: AgentsError) -> CoreError {
    match error {
        AgentsError::Lane(error) => error,
        other => failed(DOMAIN, other.to_string()),
    }
}

impl LeadService {
    pub fn new(agents: Arc<AgentDefinitions>, appearance: LeadAppearance, ops: OpScopes) -> Self {
        Self { agents, appearance, ops }
    }

    async fn file(&self, file: &'static str) -> Result<Value, CoreError> {
        self.agents.lead_file(file).await.map(Value::String).map_err(refused)
    }

    pub(super) async fn status(&self) -> Result<Value, CoreError> {
        Ok(self.agents.lead_status().await.map_err(refused)?.to_json())
    }

    async fn read(&self, req: &CoreRequest) -> Result<Value, CoreError> {
        match req.method.as_str() {
            "agent/getLeadPersona" => {
                decode::<AgentGetLeadPersonaParams>(req)?;
                self.file(PERSONA_FILE).await
            }
            "agent/getLeadAgentBody" => {
                decode::<AgentGetLeadAgentBodyParams>(req)?;
                self.agents.lead_agent_body().await.map(Value::String).map_err(refused)
            }
            "agent/getLeadStatus" => {
                decode::<AgentGetLeadStatusParams>(req)?;
                self.status().await
            }
            "agent/getLeadHomeRoute" => {
                decode::<AgentGetLeadHomeRouteParams>(req)?;
                self.agents.mixy_home_route().await.map_err(refused)
            }
            "agent/getLeadAppearance" => {
                decode::<AgentGetLeadAppearanceParams>(req)?;
                Ok(self.appearance.get())
            }
            other => Err(wrong_method(DOMAIN, other)),
        }
    }

    /// The mutation `req` carries, with what re-reads its answer for a duplicate whose stored
    /// result was too large.
    async fn mutate(&self, req: &CoreRequest) -> Result<Value, CoreError> {
        match req.method.as_str() {
            // The arguments go to Node's functions as the caller sent them: `String(text ?? '')`,
            // `typeof created !== 'boolean'` and `oneLine(description)` judge them, not a typed
            // decode (a number is a persona text, a string is not a `created`).
            "agent/saveLeadPersona" => self.agents.save_lead_file(PERSONA_FILE, arg(req, "text"), None).await.map(Value::String).map_err(refused),
            "agent/saveLeadAgentBody" => self.agents.save_lead_agent_body(arg(req, "text"), None).await.map(Value::String).map_err(refused),
            "agent/setLeadCreated" => self.agents.set_lead_created(arg(req, "created"), arg(req, "description")).await.map_err(refused),
            "agent/saveLeadIdentity" => {
                // `saveLeadIdentity(payload = {})`: only an absent payload defaults.
                let payload = req.params.get("payload").cloned().unwrap_or_else(|| Value::Object(serde_json::Map::new()));
                self.agents.save_lead_identity(&payload).await.map_err(refused)
            }
            "agent/setLeadAppearance" => self.appearance.set(arg(req, "avatar")).await.map_err(refused),
            other => Err(wrong_method(DOMAIN, other)),
        }
    }

    async fn reproduce(&self, req: &CoreRequest) -> Result<Value, CoreError> {
        match req.method.as_str() {
            "agent/saveLeadPersona" => self.file(PERSONA_FILE).await,
            "agent/saveLeadAgentBody" => self.agents.lead_agent_body().await.map(Value::String).map_err(refused),
            "agent/setLeadAppearance" => Ok(self.appearance.get()),
            _ => self.status().await,
        }
    }
}

/// The lead methods as the desktop window asks them: `getLeadStatus` carries whether Mixy exists (`withMixyExists`
/// of the runtime's route) and the once-per-profile `created` decision (`leadStatus` of `session-host-lifecycle.ts`,
/// `resolveMixyCreated` of `mixy-first.ts`); every other method is [`LeadService`]'s own.
pub struct DesktopLeadStatus {
    inner: LeadService,
    agents: Arc<AgentDefinitions>,
    homes: AgentHomeSessions,
}

const STATUS_UNREADABLE: &str = "Mixy's status could not be read.";

/// `resolveMixyCreated`: whether Mixy exists, and the `created` flag to persist when the profile has none yet (her home
/// thread or evidence of her marks it created, so the answer is unchanged by the decision). Refused when `exists` could
/// not be read: no answer, and nothing decided.
fn mixy_decision(exists: Option<bool>, created: Option<bool>, existing: bool) -> Result<(bool, Option<bool>), CoreError> {
    let Some(exists) = exists else { return Err(failed(DOMAIN, STATUS_UNREADABLE)) };
    Ok((exists, created.is_none().then_some(existing || exists)))
}

impl DesktopLeadStatus {
    pub fn new(inner: LeadService, agents: Arc<AgentDefinitions>, homes: AgentHomeSessions) -> Self {
        Self { inner, agents, homes }
    }

    /// The raw status with `exists`, and `created` as the window shows it (the same fact).
    async fn resolved(&self) -> Result<Value, CoreError> {
        let (created, name, avatar) = self.agents.lead_manifest().await.map_err(refused)?;
        // `withMixyExists`: the one rule, unknown when it could not be read.
        let (exists, home_chatted) = match self.agents.resolve_mixy_exists(created, &name).await {
            Ok((exists, home_chatted)) => (Some(exists), home_chatted),
            Err(AgentsError::Evidence(_)) => (None, false),
            Err(error) => return Err(refused(error)),
        };
        let existing = if exists.is_some() && created.is_none() { self.homes.has_home(MIXY_AGENT_ID).await? } else { false };
        let (exists, persist) = mixy_decision(exists, created, existing)?;
        if let Some(created) = persist {
            self.agents.set_lead_created(&Value::Bool(created), &Value::Null).await.map_err(refused)?;
        }
        let route = self.agents.mixy_route().await.map_err(refused)?;
        let mut value = LeadStatus { created, name, avatar, home_chatted, route }.to_json();
        if let Some(fields) = value.as_object_mut() {
            fields.insert("exists".to_owned(), Value::Bool(exists));
            fields.insert("created".to_owned(), Value::Bool(exists));
        }
        Ok(value)
    }
}

#[async_trait]
impl DomainService for DesktopLeadStatus {
    fn methods(&self) -> &'static [&'static str] {
        self.inner.methods()
    }

    async fn call(&self, req: CoreRequest) -> Result<Reply, CoreError> {
        if req.method.as_str() != "agent/getLeadStatus" {
            return self.inner.call(req).await;
        }
        decode::<AgentGetLeadStatusParams>(&req)?;
        self.resolved().await.map(Reply::Value)
    }

    fn notify(&self, method: Method, params: Value, from: ConnectionId) -> Admit {
        self.inner.notify(method, params, from)
    }
}

#[async_trait]
impl DomainService for LeadService {
    fn methods(&self) -> &'static [&'static str] {
        LEAD_METHODS
    }

    async fn call(&self, req: CoreRequest) -> Result<Reply, CoreError> {
        if req.method.as_str().starts_with("agent/get") {
            return self.read(&req).await.map(Reply::Value);
        }
        self.ops.run(&req, None, || self.mutate(&req), || self.reproduce(&req)).await
    }

    fn notify(&self, _method: Method, _params: Value, _from: ConnectionId) -> Admit {
        Admit::Accepted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixy_is_created_once_the_profile_has_no_flag_and_her_home_or_existence_proves_it() {
        // The flag already decided: it is never decided again.
        assert_eq!(mixy_decision(Some(true), Some(true), false).unwrap(), (true, None));
        assert_eq!(mixy_decision(Some(false), Some(false), true).unwrap(), (false, None));
        // No flag yet: existing evidence or her home thread settles it, and the decision is persisted.
        assert_eq!(mixy_decision(Some(true), None, false).unwrap(), (true, Some(true)));
        assert_eq!(mixy_decision(Some(false), None, true).unwrap(), (false, Some(true)));
        assert_eq!(mixy_decision(Some(false), None, false).unwrap(), (false, Some(false)));
    }

    #[test]
    fn nothing_is_decided_when_whether_mixy_exists_could_not_be_read() {
        let Err(CoreError::DomainError { message: Some(message), .. }) = mixy_decision(None, None, true) else { panic!("not refused") };
        assert_eq!(message.to_string(), "Mixy's status could not be read.");
    }
}
