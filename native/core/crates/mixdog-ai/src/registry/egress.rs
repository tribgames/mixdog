//! Every image, audio and video file a provider is given is one its destination accepts, decided once for the request that is
//! actually sent.
//!
//! A registered provider is handed out wrapped by [`EgressGuard`] (`ProviderRegistry::accounted`, the one place a built adapter
//! becomes a registered one), so every caller that reaches an adapter through the registry (an agent turn's `attempt`, a side
//! question or a compaction fork's `send_forked`, the re-issue of a spent send, a cache warm's saved request, and the other-PC
//! model proxy through `ModelBroker::send`) passes the same three methods below. Each one
//!
//! 0. leaves out the recorded reasoning this provider and model cannot read ([`replay_side`]);
//! 1. captures every image occurrence of the request as it stands (an image part, an attachment reference, a `data:` URL, a link,
//!    a file id, and any image block of a message's recorded provider form), before any projection; a request with none is
//!    sent as it is;
//! 2. resolves the route the request actually takes ([`ProviderAdapter::image_route`]) to one pinned plan;
//! 3. reads the recorded verdict and the stored bytes of each image from the attachment store ([`ImageSupply`]; a send decodes
//!    nothing of its own) and lets the destination matrix choose the original, a stored rendition, or a refusal;
//! 4. sends a route that reads no image the omission text in each image's place;
//! 5. seals the request against that plan: either every other occurrence is accounted for, or the whole request is [`NotSent`]
//!    with every blocker named, and the adapter is never called;
//! 6. settles the audio and video of the request ([`media`]): the new message's go or end the send, an earlier message's may be
//!    left out, and the stored bytes of those that go are read;
//! 7. raises a notice of what was left out (`provider-images-not-sent`), which the run shows once for a model.
//!
//! What comes back is told without the bytes of any file the provider's answer repeats: every error a route ends in passes here,
//! before it is shown, stored or logged.
//!
//! The adapter then encodes a request whose images are exactly the sealed ones. A refused request is no send the ledger writes a
//! row for: the guard is outside the accounting wrapper.

pub mod media;
pub mod replay_side;

use std::sync::Arc;

use async_trait::async_trait;
use futures::stream::StreamExt as _;
use mixdog_core_api::domain::cache_warm::CacheWarmSend;
use mixdog_core_api::domain::cache_warm::WarmContext;
use mixdog_core_api::domain::cache_warm::WarmFailure;
use mixdog_core_api::domain::cache_warm::WarmUsage;
use mixdog_core_api::domain::image_supply::ImageSupply;
use mixdog_core_api::domain::image_supply::NoSupply;
use mixdog_core_api::domain::image_supply::PrepareFailure;
use mixdog_core_api::domain::image_supply::prepare_intent;
use mixdog_core_api::domain::keepalive::KeepaliveSchedule;
use mixdog_core_api::domain::media_input::MediaInputs;
use mixdog_core_api::domain::media_input::MediaWire;
use mixdog_core_api::domain::prepared_request::DraftRequest;
use mixdog_core_api::domain::prepared_request::PreparedRequest;
use mixdog_core_api::domain::provider::DeliveryState;
use mixdog_core_api::domain::provider::ErrorKind;
use mixdog_core_api::domain::provider::FirstResponseBudget;
use mixdog_core_api::domain::provider::MediaSupport;
use mixdog_core_api::domain::provider::ModelListing;
use mixdog_core_api::domain::provider::ModelRequest;
use mixdog_core_api::domain::provider::ModelStream;
use mixdog_core_api::domain::provider::ProviderAdapter;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_api::domain::provider::RetryLine;
use mixdog_core_api::domain::provider::SendEnd;
use mixdog_core_api::domain::provider::SendStages;
use mixdog_core_api::domain::provider::WireCodec;
use mixdog_core_api::domain::provider::WireRouting;
use mixdog_core_api::domain::retry::RetryPolicy;
use mixdog_image_egress::NotSent;
use mixdog_image_egress::Reason;
use mixdog_image_egress::route::RouteFacts;
use mixdog_protocol::JsonValue;
use mixdog_protocol::ProviderId;
use mixdog_protocol::media::MediaKind;
use tokio_util::sync::CancellationToken;

/// Max concurrent image-intent preparations per request while preserving deterministic input order.
const IMAGE_PREPARE_CONCURRENCY: usize = 8;

async fn prepare_with_inline_gate(
    plan: &mixdog_image_egress::Plan,
    intent: &mixdog_image_egress::ImageIntent,
    supply: &dyn ImageSupply,
    inline_gate: &tokio::sync::Semaphore,
) -> Result<mixdog_image_egress::PreparedImage, PrepareFailure> {
    let _permit = if matches!(intent.source, mixdog_image_egress::ImageSource::Base64 { .. } | mixdog_image_egress::ImageSource::DataUrl(_)) {
        Some(inline_gate.acquire().await.expect("inline gate open"))
    } else {
        None
    };
    prepare_intent(plan, intent, supply).await
}

fn supply() -> Arc<dyn ImageSupply> {
    mixdog_core_api::domain::image_supply::installed().unwrap_or_else(|| Arc::new(NoSupply))
}

/// The supply could not answer: nothing is claimed about any image and nothing is sent.
fn unavailable(why: &str) -> ProviderError {
    let mut error = ProviderError::new(ErrorKind::InvalidRequest, DeliveryState::NotSent);
    error.message = format!("Nothing was sent. The images in this request could not be checked just now ({why}). Try again in a moment.");
    error
}

/// `error` without the bytes of a file of the request that the provider's answer repeats.
fn without_file_bytes(mut error: ProviderError) -> ProviderError {
    error.message = crate::service::error_text::without_inline_data(&error.message);
    error
}

/// What a request left out for its route, counted by kind (images, audio, video).
#[derive(Default)]
struct LeftOut {
    /// Images of the message this request sends for the first time.
    message_images: usize,
    /// Files of earlier messages the route takes nothing of.
    unsupported: [usize; 3],
    /// Audio and video of earlier messages the request had no room for.
    limit: [usize; 3],
}

const KINDS: [&str; 3] = ["image", "audio", "video"];

impl LeftOut {
    fn raise(&self, request: &ModelRequest) {
        let model = &request.model;
        if self.message_images > 0 {
            let count = self.message_images;
            let text = format!("{count} image(s) of this message were not sent to {model}: {model} takes no images.");
            raise(request, text, [count, 0, 0], "message", "unsupported");
        }
        for (counts, reason, why) in [
            (self.unsupported, "unsupported", format!("{model} does not take them here")),
            (self.limit, "limit", format!("the request would pass the size limit of {model}")),
        ] {
            if counts == [0; 3] {
                continue;
            }
            let names = ["image(s)", "audio file(s)", "video(s)"];
            let listed: Vec<String> = counts.iter().zip(names).filter(|(count, _)| **count > 0).map(|(count, name)| format!("{count} {name}")).collect();
            let text = format!("{} from earlier in this conversation are not sent to {model}: {why}. The conversation keeps them.", listed.join(", "));
            raise(request, text, counts, "history", reason);
        }
    }
}

/// The one event for whatever a request left out. `count` and `model` are what a client that knows only images reads; `kinds`
/// lists what the count is made of.
fn raise(request: &ModelRequest, text: String, counts: [usize; 3], scope: &str, reason: &str) {
    let kinds: Vec<&str> = KINDS.into_iter().zip(counts).filter(|(_, count)| *count > 0).map(|(kind, _)| kind).collect();
    let mut payload = mixdog_core_api::domain::provider::NoticePayload::new(IMAGES_NOT_SENT)
        .param("count", counts.iter().sum::<usize>().to_string())
        .param("model", &request.model)
        .param("scope", scope)
        .param("kinds", kinds.join(","))
        .param("reason", reason);
    for (kind, count) in KINDS.into_iter().zip(counts).filter(|(_, count)| *count > 0) {
        payload = payload.param(kind, count.to_string());
    }
    request.options.send_identity.raise_coded_notice_once(text, true, payload);
}

/// The code of the notice of what a request left out.
pub const IMAGES_NOT_SENT: &str = "provider-images-not-sent";

/// A request as its adapter is given it, with the audio and video it carries; `None` for a request that held none.
pub(crate) struct Prepared {
    pub request: Arc<ModelRequest>,
    carried: Option<media::Carried>,
}

/// `request` with every image, audio and video file settled for the route `adapter` sends it on, for a model of `inputs`, and the
/// notice of what was left out raised on the send.
pub(crate) async fn prepare(adapter: &dyn ProviderAdapter, request: Arc<ModelRequest>, inputs: MediaInputs) -> Result<Prepared, ProviderError> {
    prepare_with(adapter, request, &|_: &str| inputs, &media::Refused::default()).await
}

/// The provider and model a file was sent to, as an answer's row names them.
fn route_of(adapter: &dyn ProviderAdapter, model: &str) -> String {
    format!("{}/{model}", adapter.id().as_str())
}

async fn prepare_with(
    adapter: &dyn ProviderAdapter,
    request: Arc<ModelRequest>,
    inputs: &(dyn Fn(&str) -> MediaInputs + Send + Sync),
    refused: &media::Refused,
) -> Result<Prepared, ProviderError> {
    let mut left_out = LeftOut::default();
    let request = replay_side::settle(adapter.id().as_str(), request);
    let request = prepare_images(adapter, request, &mut left_out).await?;
    if !media::holds_media(&request.messages) {
        left_out.raise(&request);
        return Ok(Prepared { request, carried: None });
    }
    let stated = inputs(&request.model);
    let takes = |kind| if kind == MediaKind::Audio { stated.audio } else { stated.video };
    if media::kinds_sent(&request.messages).into_iter().any(|kind| takes(kind) != Some(false)) {
        adapter.learn_media(&request).await?;
    } else {
        // Files of earlier messages alone: asked for where the answer decides whether they go. Without one they stay out, and the
        // message goes all the same.
        let wire = adapter.media_wire(&request).await;
        let open = |kind| match wire {
            MediaWire::Unlearned => takes(kind) == Some(true),
            MediaWire::Unlisted => takes(kind) != Some(false),
            _ => false,
        };
        if media::kinds_of(&request.messages).into_iter().any(open) {
            let _ = adapter.learn_media(&request).await;
        }
    }
    let wire = adapter.media_wire(&request).await;
    let support = adapter.media_support(&request).await.with_media(inputs(&request.model), wire);
    let supply = supply();
    let request = media::learn(request, &support, supply.as_ref()).await?;
    let (session, model) = (request.options.session_id.clone().unwrap_or_default(), request.model.clone());
    let settled = media::settle(request, support, wire, &route_of(adapter, &model), |file| refused.why(&session, &model, file))?;
    for (kind, why) in settled.left_out {
        let counts = if why == media::Why::Limit { &mut left_out.limit } else { &mut left_out.unsupported };
        counts[if kind == MediaKind::Audio { 1 } else { 2 }] += 1;
    }
    left_out.raise(&settled.request);
    Ok(Prepared { request: media::with_bytes(settled.request, supply.as_ref()).await?, carried: Some(settled.carried) })
}

/// `request` with every image occurrence prepared for the route it takes: the same request where it holds none, else the sealed
/// request with the prepared images in their places (content and recorded form alike). An image the route cannot take only
/// because it reads no image goes as the omission text; any other ends the call with every such blocker named, and nothing is
/// sent.
async fn prepare_images(adapter: &dyn ProviderAdapter, request: Arc<ModelRequest>, left_out: &mut LeftOut) -> Result<Arc<ModelRequest>, ProviderError> {
    let session = request.options.session_id.clone().unwrap_or_default();
    let draft = DraftRequest::new(request, &session, "");
    if draft.intents().is_empty() {
        return Ok(draft.into_request());
    }
    let plan = mixdog_image_egress::route::resolve(&adapter.image_route(draft.request()).await);
    let (draft, outcomes) = if !plan.policy().vision {
        let omitted: Vec<_> = draft.intents().iter().map(|intent| intent.origin.clone()).collect();
        left_out.message_images = draft.new_prompt_images(&omitted);
        left_out.unsupported[0] = omitted.len() - left_out.message_images;
        (draft.omitting(&omitted), Vec::new())
    } else {
        let supply = supply();
        let intents = draft.intents();
        let mut outcomes = Vec::with_capacity(intents.len());
        let mut omitted = Vec::new();
        let plan_ref = &plan;
        let supply_ref = supply.as_ref();
        // Serialize inline base64/data-URL imports so at most one large payload copy is held before vault admission,
        // while stored references prepare concurrently up to IMAGE_PREPARE_CONCURRENCY.
        let inline_gate = tokio::sync::Semaphore::new(1);
        let mut prepared = futures::stream::FuturesOrdered::new();
        let mut next_idx = 0;
        while next_idx < intents.len() && prepared.len() < IMAGE_PREPARE_CONCURRENCY {
            prepared.push_back(prepare_with_inline_gate(plan_ref, &intents[next_idx], supply_ref, &inline_gate));
            next_idx += 1;
        }
        let mut completed_idx = 0;
        while let Some(result) = prepared.next().await {
            if next_idx < intents.len() {
                prepared.push_back(prepare_with_inline_gate(plan_ref, &intents[next_idx], supply_ref, &inline_gate));
                next_idx += 1;
            }
            let intent = &intents[completed_idx];
            completed_idx += 1;
            match result {
                Ok(image) => outcomes.push(Ok(image)),
                Err(PrepareFailure::Refused(refusal)) if refusal.reason == Reason::NoVision => omitted.push(intent.origin.clone()),
                Err(PrepareFailure::Refused(refusal)) => outcomes.push(Err(refusal)),
                Err(PrepareFailure::Unavailable(why)) => return Err(unavailable(&why)),
            }
        }
        drop(prepared);
        left_out.message_images = draft.new_prompt_images(&omitted);
        left_out.unsupported[0] = omitted.len() - left_out.message_images;
        (draft.omitting(&omitted), outcomes)
    };
    let mut batch = plan.batch(draft.intents().iter().map(|intent| intent.origin.clone()).collect());
    for outcome in outcomes {
        match outcome {
            Ok(image) => batch.accept(image),
            Err(refusal) => batch.refuse(refusal),
        }
    }
    let refused = |mut not_sent: NotSent, draft: &DraftRequest| {
        draft.offer_new_context(&mut not_sent);
        ProviderError::images_not_sent(not_sent)
    };
    let sealed = batch.seal().map_err(|not_sent| refused(not_sent, &draft))?;
    let prepared = PreparedRequest::seal(draft.clone(), plan, sealed).map_err(|not_sent| refused(not_sent, &draft))?;
    Ok(Arc::new(prepared.wire_request()))
}

/// The wrapped provider with what decides the audio and video of its requests.
struct Route {
    inner: Arc<dyn ProviderAdapter>,
    inputs: InputsOf,
    refused: Arc<media::Refused>,
}

impl Route {
    async fn prepare(&self, request: Arc<ModelRequest>) -> Result<Prepared, ProviderError> {
        prepare_with(self.inner.as_ref(), request, self.inputs.as_ref(), &self.refused).await
    }

    /// What tells the provider's refusal of the audio and video of an attempt; nothing for a request that held none.
    fn watch(&self, prepared: &Prepared) -> Option<media::Attempt> {
        let Prepared { request, carried } = prepared;
        carried.as_ref().map(|carried| media::Attempt {
            refused: Arc::clone(&self.refused),
            route: route_of(self.inner.as_ref(), &request.model),
            session: request.options.session_id.clone(),
            model: request.model.clone(),
            carried: carried.clone(),
        })
    }
}

/// The cache warm of the wrapped provider, sent the prepared request: a warm refused for an image cancels that warm only.
struct GuardedWarm {
    route: Arc<Route>,
}

#[async_trait]
impl CacheWarmSend for GuardedWarm {
    async fn send_cache_warm(
        &self,
        request: &ModelRequest,
        ctx: &WarmContext<'_>,
        cancel: &CancellationToken,
        on_usage: &mut (dyn for<'u> FnMut(&'u WarmUsage) + Send),
    ) -> Result<WarmUsage, WarmFailure> {
        let Some(warm) = self.route.inner.cache_warm() else { return Err(WarmFailure::new("provider has no cache-warm mode")) };
        let prepared = self.route.prepare(Arc::new(request.clone())).await.map_err(|error| WarmFailure::new(error.into_message()))?;
        warm.send_cache_warm(&prepared.request, ctx, cancel, on_usage).await.map_err(|failure| WarmFailure {
            message: crate::service::error_text::without_inline_data(&failure.message),
            error: failure.error.map(without_file_bytes),
            ..failure
        })
    }
}

/// What a model reads beside text and images, by its id.
pub type InputsOf = Arc<dyn Fn(&str) -> MediaInputs + Send + Sync>;

pub struct EgressGuard {
    inner: Arc<dyn ProviderAdapter>,
    warm: Option<GuardedWarm>,
    route: Arc<Route>,
}

impl EgressGuard {
    /// A guard that knows no model's inputs: its routes take no audio and no video.
    pub fn wrap(inner: Arc<dyn ProviderAdapter>) -> Arc<dyn ProviderAdapter> {
        Self::with_inputs(inner, Arc::new(|_| MediaInputs::default()))
    }

    pub fn with_inputs(inner: Arc<dyn ProviderAdapter>, inputs: InputsOf) -> Arc<dyn ProviderAdapter> {
        let route = Arc::new(Route { inner: Arc::clone(&inner), inputs, refused: Arc::default() });
        let warm = inner.cache_warm().map(|_| GuardedWarm { route: Arc::clone(&route) });
        Arc::new(Self { inner, warm, route })
    }
}

#[async_trait]
impl ProviderAdapter for EgressGuard {
    fn id(&self) -> &ProviderId {
        self.inner.id()
    }
    async fn quota_eligibility(&self, model: &str, account_pin: Option<&str>) -> Option<bool> {
        self.inner.quota_eligibility(model, account_pin).await
    }
    async fn quota_exhaustion_info(&self, model: &str, account_pin: Option<&str>) -> Option<mixdog_core_api::domain::provider::QuotaExhaustionInfo> {
        self.inner.quota_exhaustion_info(model, account_pin).await
    }
    fn codec(&self) -> &dyn WireCodec {
        self.inner.codec()
    }
    fn retry_policy(&self) -> &RetryPolicy {
        self.inner.retry_policy()
    }
    fn retry_policy_for(&self, model: &str) -> &RetryPolicy {
        self.inner.retry_policy_for(model)
    }
    fn retry_policy_of(&self, request: &ModelRequest) -> &RetryPolicy {
        self.inner.retry_policy_of(request)
    }
    async fn prepare_send(&self, request: &ModelRequest) {
        self.inner.prepare_send(request).await;
    }
    fn send_stages_of(&self, request: &ModelRequest) -> SendStages {
        self.inner.send_stages_of(request)
    }
    fn retry_line_of(&self, request: &ModelRequest) -> Option<RetryLine> {
        self.inner.retry_line_of(request)
    }
    fn keepalive(&self) -> &KeepaliveSchedule {
        self.inner.keepalive()
    }
    async fn attempt(&self, request: Arc<ModelRequest>) -> Result<Box<dyn ModelStream>, ProviderError> {
        let prepared = self.route.prepare(request).await?;
        let watch = self.route.watch(&prepared);
        media::watched(watch, self.inner.attempt(prepared.request).await)
    }
    fn models(&self) -> Option<&dyn ModelListing> {
        self.inner.models()
    }
    fn wire_routing(&self) -> Option<&dyn WireRouting> {
        self.inner.wire_routing()
    }
    async fn settle_send(&self, group: &str, end: SendEnd) {
        self.inner.settle_send(group, end).await;
    }
    fn release_send(&self, group: &str) {
        self.inner.release_send(group);
    }
    fn release_session(&self, session_id: &str) {
        self.route.refused.forget(session_id);
        self.inner.release_session(session_id);
    }
    /// What the provider refused of the session's files stays known until the session ends.
    fn release_unloaded_session(&self, session_id: &str) {
        self.inner.release_unloaded_session(session_id);
    }
    fn begin_loop(&self) {
        self.inner.begin_loop();
    }
    fn release_transport_scope(&self, scope: &str) {
        self.inner.release_transport_scope(scope);
    }
    fn native_pdf(&self) -> bool {
        self.inner.native_pdf()
    }
    fn computer_coordinate_space(&self, model: &str) -> mixdog_core_api::domain::computer::CoordinateSpace {
        self.inner.computer_coordinate_space(model)
    }
    fn served_model_may_change_coordinate_space(&self, model: &str) -> bool {
        self.inner.served_model_may_change_coordinate_space(model)
    }
    fn native_documents(&self) -> Option<bool> {
        self.inner.native_documents()
    }
    fn input_excludes_cache(&self) -> Option<bool> {
        self.inner.input_excludes_cache()
    }
    /// The one place the route's own documents, its wire's audio and video, and the model's inputs meet.
    async fn media_support(&self, request: &ModelRequest) -> MediaSupport {
        self.inner.media_support(request).await.with_media((self.route.inputs)(&request.model), self.inner.media_wire(request).await)
    }
    async fn media_wire(&self, request: &ModelRequest) -> MediaWire {
        self.inner.media_wire(request).await
    }
    async fn learn_media(&self, request: &ModelRequest) -> Result<(), ProviderError> {
        self.inner.learn_media(request).await
    }
    async fn takes_vision(&self, request: &ModelRequest) -> bool {
        self.inner.takes_vision(request).await
    }
    async fn image_route(&self, request: &ModelRequest) -> RouteFacts {
        self.inner.image_route(request).await
    }
    fn first_response_budget(&self, model: &str, parameters: Option<&JsonValue>) -> Option<FirstResponseBudget> {
        self.inner.first_response_budget(model, parameters)
    }
    fn cache_warm(&self) -> Option<&dyn CacheWarmSend> {
        self.warm.as_ref().map(|warm| warm as &dyn CacheWarmSend)
    }
    fn input_count(&self) -> Option<&dyn mixdog_core_api::domain::input_count::InputCount> {
        self.inner.input_count()
    }
    fn send_stages(&self, model: &str) -> SendStages {
        self.inner.send_stages(model)
    }
    fn retry_line(&self, model: &str) -> Option<RetryLine> {
        self.inner.retry_line(model)
    }
    fn recovers_spent(&self, request: &ModelRequest, failure: &ProviderError) -> bool {
        !media::is_media_refusal(failure) && self.inner.recovers_spent(request, failure)
    }
    fn recovers_cut(&self, request: &ModelRequest, failure: &ProviderError) -> bool {
        !media::is_media_refusal(failure) && self.inner.recovers_cut(request, failure)
    }
    fn recovery_line(&self, model: &str, failure: &ProviderError) -> Option<String> {
        self.inner.recovery_line(model, failure)
    }
    async fn recover_spent(&self, request: Arc<ModelRequest>) -> Result<Box<dyn ModelStream>, ProviderError> {
        let prepared = self.route.prepare(request).await?;
        let watch = self.route.watch(&prepared);
        media::watched(watch, self.inner.recover_spent(prepared.request).await)
    }
}

#[cfg(test)]
mod tests;
