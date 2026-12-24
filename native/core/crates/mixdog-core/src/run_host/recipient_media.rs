//! Whether the model an `agent` or `session` call hands work to takes the audio and video attached to it, asked before
//! anything is sent. Only what is known at the call decides: a route whose provider is not registered, or a recipient whose
//! route is not known yet, passes, and the send refuses the file there.

use std::io::Cursor;
use std::sync::Arc;

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use mixdog_agent::agent_tool::flow::preset::resolve_agent_spawn_preset;
use mixdog_agent::agent_tool::flow::seams::shown_route;
use mixdog_agent::agent_tool::flow::send::next_send_route;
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
use mixdog_core_base::support::on_lane;
use mixdog_core_ports::ports::route_facts::RouteFacts;
use mixdog_core_run::run_host::route_chain::BotRoutes;
use mixdog_core_run::run_host::route_chain::route_candidates;
use mixdog_protocol::media::media_format;
use mixdog_protocol::media::probe_media;
use mixdog_rt::CancellationToken;
use mixdog_rt::DurabilityIo;
use mixdog_rt::InLane;
use mixdog_rt::InteractiveIo;
use mixdog_services::task_reports::collect::store_attachment;
use mixdog_store::blobs::BlobStore;
use mixdog_store::blobs::digest_of_reference;
use mixdog_store::fsio::IoLane;
use mixdog_store::fsio::WriteLane;
use mixdog_tools::orch::agent::AgentPort;
use mixdog_tools::orch::agent::AgentReply;
use mixdog_tools::orch::agent::AgentRequest;
use mixdog_tools::orch::util::PortError;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use super::agent_send_world::AgentConfig;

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
        let adapter = self.0.registered(&route.provider.to_lowercase())?;
        let request = ModelRequest { model: route.model.clone(), messages: Vec::new(), tools: Vec::new(), options: RequestOptions::default() };
        adapter.learn_media(&request).await.ok()?;
        Some(adapter.media_support(&request).await)
    }
}

/// The check a call makes for its recipient.
#[async_trait]
pub trait RecipientCheck: Send + Sync {
    /// `parts` as stored prompt parts, the files among them still held inline ([`HELD_BYTES`]) stored now; `Err` is why the
    /// model of `route`, the one the turn runs on, cannot take the audio or video among them, and nothing is stored then.
    async fn admit(&self, route: Option<&ModelRoute>, parts: &[Value]) -> Result<Vec<Value>, String>;
    /// The route `agent` is configured to run on.
    async fn agent_route(&self, agent: &str) -> Option<ModelRoute>;
}

/// The key of a resolved part that still holds its file's bytes (base64), which its `attachmentRef` names once stored.
pub const HELD_BYTES: &str = "data";

/// The route the next turn of `session` runs on; `agent`'s configured one only while the session has none of its own.
pub async fn recipient_route(check: &dyn RecipientCheck, session: Option<&Map<String, Value>>, agent: &str) -> Option<ModelRoute> {
    let own = session.and_then(|session| ModelRoute::of(&Value::Object(shown_route(session, None))));
    if own.is_some() || agent.is_empty() { own } else { check.agent_route(agent).await }
}

pub struct RecipientMedia {
    pub media: Arc<dyn RouteMedia>,
    pub config: Arc<dyn AgentConfig>,
    pub bots: Arc<dyn BotRoutes>,
    pub blobs: BlobStore,
    pub io: InteractiveIo,
    pub durability: DurabilityIo,
}

/// Whether a prompt part carries an audio or video file.
fn is_media(part: &Value) -> bool {
    part.get("type").and_then(Value::as_str) == Some("file") && part.get("mimeType").and_then(Value::as_str).and_then(media_format).is_some()
}

/// The bytes a resolved part still holds.
fn held_bytes(part: &Value) -> Option<Result<Vec<u8>, String>> {
    let data = part.get(HELD_BYTES)?.as_str()?;
    Some(STANDARD.decode(data).map_err(|error| error.to_string()))
}

fn item<L: IoLane>(lane: &InLane<L>, blobs: &BlobStore, part: &Value) -> Option<(String, MediaItem)> {
    let text = |key: &str| part.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
    let bytes = match held_bytes(part) {
        Some(bytes) => bytes.ok()?,
        None => blobs.read(lane, &digest_of_reference(&text("attachmentRef"))?).ok()?,
    };
    let size = bytes.len() as u64;
    let name = text("filename");
    let facts = probe_media(Cursor::new(bytes), &text("mimeType"), &name)?;
    Some((name, MediaItem { format: facts.format, bytes: size, seconds: facts.seconds }))
}

fn store_held<L: WriteLane>(lane: &InLane<L>, blobs: &BlobStore, mut part: Value) -> Result<Value, String> {
    if let Some(bytes) = held_bytes(&part) {
        store_attachment(blobs, lane, &bytes?)?;
        if let Some(part) = part.as_object_mut() {
            part.shift_remove(HELD_BYTES);
        }
    }
    Ok(part)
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
    async fn admit(&self, route: Option<&ModelRoute>, parts: &[Value]) -> Result<Vec<Value>, String> {
        let support = match route {
            Some(route) if parts.iter().any(is_media) => self.media.support(route).await.map(|support| (route, support)),
            _ => None,
        };
        if let Some((route, support)) = support {
            let (blobs, media) = (self.blobs.clone(), parts.iter().filter(|part| is_media(part)).cloned().collect::<Vec<_>>());
            let files = on_lane(self.io, &CancellationToken::new(), move |lane| media.iter().filter_map(|part| item(lane, &blobs, part)).collect::<Vec<_>>())
                .await
                .map_err(|error| error.to_string())?;
            if let Some(refusal) = refused_by(&support, &files, &route.model) {
                return Err(refusal);
            }
        }
        if !parts.iter().any(|part| part.get(HELD_BYTES).is_some()) {
            return Ok(parts.to_vec());
        }
        let (blobs, parts) = (self.blobs.clone(), parts.to_vec());
        on_lane(self.durability, &CancellationToken::new(), move |lane| parts.into_iter().map(|part| store_held(lane, &blobs, part)).collect())
            .await
            .map_err(|error| error.to_string())?
    }

    async fn agent_route(&self, agent: &str) -> Option<ModelRoute> {
        let agent = normalize_agent_name(agent);
        let config = self.config.agent();
        let candidates = route_candidates(&config, &agent, &*self.bots).await.ok()?;
        ModelRoute::of(&resolve_agent_spawn_preset(&config, &json!({ "agent": agent }), &candidates).ok()?.preset)
    }
}

/// The route the turn an `agent` call asks for runs on; `None` when the call does not tell.
#[async_trait]
pub trait WorkerRoutes: Send + Sync {
    async fn route(&self, thread: &ThreadId, args: &Value) -> Option<ModelRoute>;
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
    async fn route(&self, thread: &ThreadId, args: &Value) -> Option<ModelRoute> {
        if !clean(args.get("model")).is_empty() {
            // A name that resolves to no model is the call's own refusal.
            let named = resolve_requested_model(args, Some(&*self.catalog)).await.ok();
            return named.and_then(|(args, _)| ModelRoute::of(&args));
        }
        let target = [clean(args.get("tag")), clean(args.get("sessionId"))].into_iter().find(|target| !target.is_empty());
        let existing = match target {
            Some(target) => self.registry.resolve_tag(&target, &self.scopes.scope_of(thread), ResolveOptions::default()).await.ok().flatten(),
            None => None,
        };
        let worker = match existing {
            Some(id) => self.sessions.session(&id).await,
            None => None,
        };
        let mut agent = clean(args.get("agent"));
        if let Some(worker) = worker {
            if agent.is_empty() {
                agent = clean(worker.get("agent"));
            }
            // A route that cannot be told fails the send itself.
            let route = next_send_route(&*self.sessions, worker, args).await.ok()?;
            if let Some(route) = ModelRoute::of(&route) {
                return Some(route);
            }
        }
        recipient_route(&*self.check, None, &agent).await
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
    async fn execute(&self, mut request: AgentRequest<'_>) -> Result<AgentReply, PortError> {
        let parts = std::mem::take(&mut request.attachment_parts);
        let route = if parts.iter().any(is_media) { self.routes.route(request.thread, &request.args).await } else { None };
        request.attachment_parts = self
            .check
            .admit(route.as_ref(), &parts)
            .await
            .map_err(|refusal| PortError::Failed { capability: "agent".into(), message: format!("agent: {refusal}") })?;
        self.inner.execute(request).await
    }
}

#[cfg(test)]
mod tests;
