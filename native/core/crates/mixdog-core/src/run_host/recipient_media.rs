//! Whether the model an `agent` or `session` call hands work to takes the audio and video attached to it, asked before
//! anything is sent. Only what is known at the call decides: a route whose provider is not registered, or a recipient whose
//! route is not known yet, passes, and the send refuses the file there.

use std::io::Cursor;
use std::sync::Arc;

use async_trait::async_trait;
use mixdog_agent::agent_tool::flow::preset::resolve_agent_spawn_preset;
use mixdog_agent::agent_tool::flow::world::SendWorld;
use mixdog_agent::agent_tool::host::CallerScopes;
use mixdog_agent::agent_tool::host::Registry;
use mixdog_agent::agent_tool::host::ResolveOptions;
use mixdog_agent::agent_tool::model_select::ModelCatalog;
use mixdog_agent::agent_tool::model_select::resolve_requested_model;
use mixdog_agent::agent_tool::scope::normalize_agent_name;
use mixdog_ai::service::admin_route::clean;
use mixdog_core_api::domain::media_input::MediaItem;
use mixdog_core_api::domain::provider::MediaSupport;
use mixdog_core_api::domain::provider::ModelRequest;
use mixdog_core_api::domain::provider::RequestOptions;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_ports::ports::route_facts::RouteFacts;
use mixdog_core_run::run_host::route_chain::BotRoutes;
use mixdog_core_run::run_host::route_chain::route_candidates;
use mixdog_protocol::media::media_format;
use mixdog_protocol::media::probe_media;
use mixdog_rt::InteractiveIo;
use mixdog_store::blobs::BlobStore;
use mixdog_tools::orch::agent::AgentPort;
use mixdog_tools::orch::agent::AgentReply;
use mixdog_tools::orch::agent::AgentRequest;
use mixdog_tools::orch::util::PortError;
use serde_json::Value;
use serde_json::json;

use super::agent_send_world::AgentConfig;
use super::attachment_store::stored_bytes;

/// A model on a provider.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ModelRoute {
    pub provider: String,
    pub model: String,
}

impl ModelRoute {
    /// The route `value` names; `None` when it names no provider or no model.
    pub fn of(value: &Value) -> Option<Self> {
        let (provider, model) = (clean(value.get("provider")), clean(value.get("model")));
        (!provider.is_empty() && !model.is_empty()).then_some(Self { provider, model })
    }
}

/// What a route takes inline; `None` when nothing here can tell.
#[async_trait]
pub trait RouteMedia: Send + Sync {
    async fn support(&self, route: &ModelRoute) -> Option<MediaSupport>;
}

/// [`RouteMedia`] over the providers registered now.
pub struct RegisteredMedia(pub Arc<dyn RouteFacts>);

#[async_trait]
impl RouteMedia for RegisteredMedia {
    async fn support(&self, route: &ModelRoute) -> Option<MediaSupport> {
        let adapter = self.0.registered(&route.provider)?;
        let request = ModelRequest { model: route.model.clone(), messages: Vec::new(), tools: Vec::new(), options: RequestOptions::default() };
        Some(adapter.media_support(&request).await)
    }
}

/// The check a call makes for its recipient.
#[async_trait]
pub trait RecipientCheck: Send + Sync {
    /// Why the recipient cannot take the audio or video among `parts`, when none of the `routes` it may run on does.
    async fn refusal(&self, routes: &[ModelRoute], parts: &[Value]) -> Option<String>;
    /// The route `agent` is configured to run on.
    async fn agent_route(&self, agent: &str) -> Option<ModelRoute>;
}

pub struct RecipientMedia {
    pub media: Arc<dyn RouteMedia>,
    pub config: Arc<dyn AgentConfig>,
    pub bots: Arc<dyn BotRoutes>,
    pub blobs: BlobStore,
    pub io: InteractiveIo,
}

/// Whether a prompt part carries an audio or video file.
fn is_media(part: &Value) -> bool {
    part.get("type").and_then(Value::as_str) == Some("file") && part.get("mimeType").and_then(Value::as_str).and_then(media_format).is_some()
}

impl RecipientMedia {
    async fn item(&self, part: &Value) -> Option<(String, MediaItem)> {
        let text = |key: &str| part.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
        let bytes = stored_bytes(&self.blobs, self.io, &text("attachmentRef")).await?;
        let size = bytes.len() as u64;
        let name = text("filename");
        let facts = probe_media(Cursor::new(bytes), &text("mimeType"), &name)?;
        Some((name, MediaItem { format: facts.format, bytes: size, seconds: facts.seconds }))
    }
}

fn refused_by(support: &MediaSupport, files: &[(String, MediaItem)], model: &str) -> Option<String> {
    for (name, item) in files {
        if let Err(refusal) = support.check_media(item) {
            return Some(refusal.text(name, model));
        }
    }
    let items: Vec<MediaItem> = files.iter().map(|(_, item)| *item).collect();
    let refusal = support.check_media_request(&items, 0).err()?;
    let name = files.iter().rev().find(|(_, item)| item.format.kind == refusal.kind).map_or("", |(name, _)| name);
    Some(refusal.text(name, model))
}

#[async_trait]
impl RecipientCheck for RecipientMedia {
    async fn refusal(&self, routes: &[ModelRoute], parts: &[Value]) -> Option<String> {
        if routes.is_empty() {
            return None;
        }
        let mut files = Vec::new();
        for part in parts.iter().filter(|part| is_media(part)) {
            files.extend(self.item(part).await);
        }
        if files.is_empty() {
            return None;
        }
        let mut first = None;
        for route in routes {
            let refusal = refused_by(&self.media.support(route).await?, &files, &route.model)?;
            first.get_or_insert(refusal);
        }
        first
    }

    async fn agent_route(&self, agent: &str) -> Option<ModelRoute> {
        let agent = normalize_agent_name(agent);
        let config = self.config.agent();
        let candidates = route_candidates(&config, &agent, &*self.bots).await.ok()?;
        ModelRoute::of(&resolve_agent_spawn_preset(&config, &json!({ "agent": agent }), &candidates).ok()?.preset)
    }
}

/// The routes the worker an `agent` call names may run on.
#[async_trait]
pub trait WorkerRoutes: Send + Sync {
    async fn routes(&self, thread: &ThreadId, args: &Value) -> Vec<ModelRoute>;
}

/// [`WorkerRoutes`] over the agent tool's own registry, session rows and model names.
pub struct LiveWorkerRoutes {
    pub catalog: Arc<dyn ModelCatalog>,
    pub scopes: Arc<dyn CallerScopes>,
    pub registry: Arc<dyn Registry>,
    pub sessions: Arc<dyn SendWorld>,
    pub check: Arc<dyn RecipientCheck>,
}

#[async_trait]
impl WorkerRoutes for LiveWorkerRoutes {
    async fn routes(&self, thread: &ThreadId, args: &Value) -> Vec<ModelRoute> {
        if !clean(args.get("model")).is_empty() {
            // A name that resolves to no model is the call's own refusal.
            let named = resolve_requested_model(args, Some(&*self.catalog)).await.ok();
            return named.and_then(|(args, _)| ModelRoute::of(&args)).into_iter().collect();
        }
        let target = [clean(args.get("sessionId")), clean(args.get("tag"))].into_iter().find(|target| !target.is_empty());
        let existing = match target {
            Some(target) => self.registry.resolve_tag(&target, &self.scopes.scope_of(thread), ResolveOptions::default()).await.ok().flatten(),
            None => None,
        };
        let worker = match existing {
            Some(id) => self.sessions.session(&id).await,
            None => None,
        };
        let mut agent = clean(args.get("agent"));
        if agent.is_empty() {
            agent = clean(worker.as_ref().and_then(|worker| worker.get("agent")));
        }
        let configured = if agent.is_empty() { None } else { self.check.agent_route(&agent).await };
        worker.as_ref().and_then(ModelRoute::of).into_iter().chain(configured).collect()
    }
}

/// The agent tool's port, asking [`RecipientCheck`] before a spawn or a send hands files over.
pub struct MediaCheckedAgents {
    pub inner: Arc<dyn AgentPort>,
    pub routes: Arc<dyn WorkerRoutes>,
    pub check: Arc<dyn RecipientCheck>,
}

#[async_trait]
impl AgentPort for MediaCheckedAgents {
    async fn execute(&self, request: AgentRequest<'_>) -> Result<AgentReply, PortError> {
        if request.attachment_parts.iter().any(is_media) {
            let routes = self.routes.routes(request.thread, &request.args).await;
            if let Some(refusal) = self.check.refusal(&routes, &request.attachment_parts).await {
                return Err(PortError::Failed { capability: "agent".into(), message: format!("agent: {refusal}") });
            }
        }
        self.inner.execute(request).await
    }
}

#[cfg(test)]
mod tests;
