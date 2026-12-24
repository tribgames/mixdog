//! A custom provider that declares more than one wire (`wires`, `modelWires`):
//! each model is sent on the wire the config selects: its `modelWires`
//! override, else the protocol's own wire.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use mixdog_core_api::domain::keepalive::KeepaliveSchedule;
use mixdog_core_api::domain::provider::DeliveryState;
use mixdog_core_api::domain::provider::ErrorKind;
use mixdog_core_api::domain::provider::ModelListing;
use mixdog_core_api::domain::provider::ModelRequest;
use mixdog_core_api::domain::provider::ModelStream;
use mixdog_core_api::domain::provider::ProviderAdapter;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_api::domain::provider::WireCodec;
use mixdog_core_api::domain::retry::RetryPolicy;
use mixdog_protocol::ProviderId;

use crate::providers::compat::CompatProfile;
use crate::providers::compat::profile::CredentialKind;
use crate::providers::compat::profile::LegacyWire;
use crate::providers::compat::profile::Wire;
use crate::providers::compat::wire_route::WireFacts;
use crate::providers::compat::wire_route::resolve_wire;
use crate::providers::compat::wire_route::route_for;
use mixdog_core_api::domain::provider::{WireRoute, WireRouteContext, WireRouting};

/// The served wires in `CUSTOM_PROVIDER_WIRES` order, as a static slice.
fn offered(wires: &[Wire]) -> &'static [Wire] {
    const C: Wire = Wire::Chat;
    const R: Wire = Wire::Responses;
    const M: Wire = Wire::Messages;
    let has = |w: Wire| wires.contains(&w);
    match (has(C), has(R), has(M)) {
        (true, false, false) => &[C],
        (false, true, false) => &[R],
        (false, false, true) => &[M],
        (true, true, false) => &[C, R],
        (true, false, true) => &[C, M],
        (false, true, true) => &[R, M],
        _ => &[C, R, M],
    }
}

pub struct MultiWireAdapter {
    id: ProviderId,
    engines: Vec<(Wire, Arc<dyn ProviderAdapter>)>,
    profile: CompatProfile,
    model_wires: HashMap<String, Wire>,
    /// The socket warm-up of the endpoint, run before every send on an OpenAI-compatible wire (`_preconnectFn(this.baseURL)`,
    /// openai-compat.mjs:207).
    warm: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl MultiWireAdapter {
    pub fn with_warm(mut self, warm: Arc<dyn Fn() + Send + Sync>) -> Self {
        self.warm = Some(warm);
        self
    }

    /// `engines`: one adapter per served wire; `protocol_wire` is the wire of
    /// the provider's protocol (the default wire).
    pub fn new(id: ProviderId, engines: Vec<(Wire, Arc<dyn ProviderAdapter>)>, protocol_wire: Wire, model_wires: HashMap<String, Wire>) -> Self {
        #[cfg(feature = "count-work")]
        crate::work::provider_built();
        let served: Vec<Wire> = engines.iter().map(|(w, _)| *w).collect();
        let mut profile = CompatProfile::plain("custom", "http://127.0.0.1/v1", CredentialKind::Keyless);
        profile.default_wire = protocol_wire;
        profile.wires.offered = offered(&served);
        // Every existing session of a custom provider started on its protocol's wire.
        profile.wires.legacy = LegacyWire::Fixed(protocol_wire);
        Self { id, engines, profile, model_wires, warm: None }
    }

    fn wire_facts(&self, model: &str) -> WireFacts<'_> {
        WireFacts { override_wire: self.model_wires.get(model).copied(), known: true, ..WireFacts::default() }
    }

    fn route(&self, model: &str) -> Option<Wire> {
        resolve_wire(&self.profile, &self.wire_facts(model)).map(|route| route.wire)
    }

    /// The Messages wire reports input without its cache; the provider's own convention is the declared one.
    fn in_convention(&self, wire: Wire, result: Result<Box<dyn ModelStream>, ProviderError>) -> Result<Box<dyn ModelStream>, ProviderError> {
        if wire == Wire::Messages && !crate::registry::accounted::adapter_input_excludes_cache(self) {
            return crate::registry::inclusive::inclusive_attempt(result);
        }
        result
    }

    fn engine(&self, wire: Wire) -> &Arc<dyn ProviderAdapter> {
        &self.engines.iter().find(|(w, _)| *w == wire).expect("a routed wire has an engine").1
    }

    fn default_engine(&self) -> &Arc<dyn ProviderAdapter> {
        self.engine(self.profile.default_wire)
    }
}

#[async_trait]
impl ProviderAdapter for MultiWireAdapter {
    fn release_send(&self, group: &str) {
        for (_, engine) in &self.engines {
            engine.release_send(group);
        }
    }
    fn id(&self) -> &ProviderId {
        &self.id
    }

    fn codec(&self) -> &dyn WireCodec {
        self.default_engine().codec()
    }

    fn retry_policy(&self) -> &RetryPolicy {
        self.default_engine().retry_policy()
    }

    fn keepalive(&self) -> &KeepaliveSchedule {
        self.default_engine().keepalive()
    }

    async fn attempt(&self, request: Arc<ModelRequest>) -> Result<Box<dyn ModelStream>, ProviderError> {
        let model = request.model.as_str();
        let Some(wire) = self.route(model) else {
            let mut err = ProviderError::new(ErrorKind::InvalidRequest, DeliveryState::NotSent);
            err.code = Some("MODEL_NOT_ROUTABLE".into());
            err.message = format!(
                "{} model {model} is not routable: no wire it is served on is offered",
                crate::service::error_text::provider_display_name(self.id.as_str())
            );
            return Err(err);
        };
        // Only the OpenAI-compatible wires re-warm per send (`super.send`); a Messages send goes straight to the
        // Anthropic engine, which has no per-send warm-up (custom-provider.mjs:204).
        if wire != Wire::Messages
            && let Some(warm) = &self.warm
        {
            warm();
        }
        // A refusal on the selected wire is the provider's error: the wire is
        // chosen by config, never switched on the wording of a refusal.
        let result = self.engine(wire).attempt(request).await;
        self.in_convention(wire, result)
    }

    /// The images of a send travel the wire its model is routed on: that engine's branch, not the provider's name.
    async fn image_route(&self, request: &ModelRequest) -> mixdog_image_egress::route::RouteFacts {
        match self.route(request.model.as_str()) {
            Some(wire) => self.engine(wire).image_route(request).await,
            None => mixdog_image_egress::route::RouteFacts::undeclared(self.id.as_str(), &request.model),
        }
    }

    async fn media_wire(&self, request: &ModelRequest) -> mixdog_core_api::domain::media_input::MediaWire {
        match self.route(request.model.as_str()) {
            Some(wire) => self.engine(wire).media_wire(request).await,
            None => mixdog_core_api::domain::media_input::MediaWire::None,
        }
    }
    /// The convention of a custom provider is its default wire's engine's (its protocol's class, `custom-provider.mjs`).
    fn input_excludes_cache(&self) -> Option<bool> {
        self.default_engine().input_excludes_cache()
    }

    fn models(&self) -> Option<&dyn ModelListing> {
        self.default_engine().models()
    }

    fn wire_routing(&self) -> Option<&dyn WireRouting> {
        Some(self)
    }

    fn send_stages(&self, model: &str) -> mixdog_core_api::domain::provider::SendStages {
        self.route(model).map_or_else(Default::default, |wire| self.engine(wire).send_stages(model))
    }

    fn retry_line(&self, model: &str) -> Option<mixdog_core_api::domain::provider::RetryLine> {
        self.engine(self.route(model)?).retry_line(model)
    }

    /// The re-issue of a spent or cut send is the engine's of the model's wire.
    fn recovers_spent(&self, request: &ModelRequest, failure: &ProviderError) -> bool {
        self.route(&request.model).is_some_and(|wire| self.engine(wire).recovers_spent(request, failure))
    }

    fn recovers_cut(&self, request: &ModelRequest, failure: &ProviderError) -> bool {
        self.route(&request.model).is_some_and(|wire| self.engine(wire).recovers_cut(request, failure))
    }

    fn recovery_line(&self, model: &str, failure: &ProviderError) -> Option<String> {
        self.engine(self.route(model)?).recovery_line(model, failure)
    }

    async fn recover_spent(&self, request: Arc<ModelRequest>) -> Result<Box<dyn ModelStream>, ProviderError> {
        match self.route(request.model.as_str()) {
            Some(wire) => {
                let result = self.engine(wire).recover_spent(request).await;
                self.in_convention(wire, result)
            }
            None => Err(ProviderError::new(ErrorKind::Unknown, DeliveryState::NotSent)),
        }
    }

    /// A custom provider behind several wires (`createCustomProvider`: `provider.nativePdf = false`).
    fn native_pdf(&self) -> bool {
        false
    }

    fn computer_coordinate_space(&self, model: &str) -> mixdog_core_api::domain::computer::CoordinateSpace {
        self.route(model)
            .map_or_else(|| mixdog_core_api::domain::computer::CoordinateSpace::for_model(model), |wire| self.engine(wire).computer_coordinate_space(model))
    }

    fn served_model_may_change_coordinate_space(&self, model: &str) -> bool {
        self.route(model).is_none_or(|wire| self.engine(wire).served_model_may_change_coordinate_space(model))
    }

    fn begin_loop(&self) {
        for (_, engine) in &self.engines {
            engine.begin_loop();
        }
    }

    fn release_session(&self, session_id: &str) {
        for (_, engine) in &self.engines {
            engine.release_session(session_id);
        }
    }

    fn release_unloaded_session(&self, session_id: &str) {
        for (_, engine) in &self.engines {
            engine.release_unloaded_session(session_id);
        }
    }

    fn release_transport_scope(&self, scope: &str) {
        for (_, engine) in &self.engines {
            engine.release_transport_scope(scope);
        }
    }
}

#[async_trait]
impl WireRouting for MultiWireAdapter {
    /// The config decides: the model's `modelWires` override, else the protocol's wire.
    async fn resolve_wire_route(&self, model: &str, context: &WireRouteContext) -> Result<Option<WireRoute>, ProviderError> {
        Ok(route_for(&self.profile, &self.id.to_string(), model, self.wire_facts(model), context))
    }
}

#[cfg(test)]
pub(crate) mod tests;
