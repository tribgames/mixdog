use mixdog_agent::AgentError;
use mixdog_agent::one_shot::{CallShape, OneShotCall, PromptCache};
use mixdog_agent::response::is_output_limit;
use mixdog_ai::service::admin_route::{find_preset, normalize_workflow_route, primary_route_fields, provider_switched_off, route_account};
use mixdog_ai::service::routes::execution_fallbacks;
use mixdog_core_api::domain::provider::{RequestOptions, StopReason};
use mixdog_core_api::ids::ThreadId;
use mixdog_core_config::config::{agent_disabled, agent_routes::route_of};
use mixdog_core_ports::ports::route_facts::{AgentAskError, RouteSender};
use mixdog_core_run::run_host::route_fallback::{RouteVerdict, names_unavailable_model, route_fallback_verdict};
use mixdog_core_session::session::failure_record::classify_notice_reason;
use mixdog_protocol::TurnId;
use mixdog_rt::CancellationToken;
use mixdog_services::bots::beat::maintainer::MaintainerRoute;
use serde_json::{Map, Value, json};

use super::summary_host::{AcpUsageScope, MAINTAINER_ROLE, SummaryDeps, trimmed};
use super::summary_routes::maintainer_effort;
use super::title_completion::{call_wire, title_options};

pub(super) fn maintainer_routes(config: &Map<String, Value>) -> Vec<MaintainerRoute> {
    configured_routes(config, false).unwrap_or_default()
}

/// Only titles inherit Main when no Maintainer route is configured. An unavailable configured
/// chain must not silently switch to an unrelated default.
pub(super) fn configured_routes(config: &Map<String, Value>, include_default: bool) -> Result<Vec<MaintainerRoute>, &'static str> {
    if agent_disabled(config, MAINTAINER_ROLE) {
        return Ok(Vec::new());
    }
    let stored = config.get("agents").and_then(|agents| agents.get(MAINTAINER_ROLE));
    let default = config.get("default").filter(|_| include_default);
    for source in stored.into_iter().chain(default) {
        let route = match source {
            Value::Array(_) => return Err("Error: Session title maintenance route requires provider and model."),
            Value::Object(_) => normalize_workflow_route(source, &json!({}), false).ok().flatten(),
            Value::String(_) => route_of(config, source),
            _ => None,
        }
        .or_else(|| {
            let primary = source.as_object().or_else(|| find_preset(config, Some(source))?.as_object())?;
            (!trimmed(primary.get("provider")).is_empty() && !trimmed(primary.get("model")).is_empty()).then(|| Value::Object(primary_route_fields(primary)))
        });
        let Some(route) = route else { continue };
        let fallbacks = execution_fallbacks(&route).unwrap_or_default();
        return Ok(std::iter::once(route).chain(fallbacks).filter_map(|entry| usable_route(config, &entry)).collect());
    }
    Ok(Vec::new())
}

/// The route of one stored entry; `None` when it names no provider and model, or its provider is switched off.
pub(super) fn usable_route(config: &Map<String, Value>, entry: &Value) -> Option<MaintainerRoute> {
    let provider = trimmed(entry.get("provider"));
    let model = trimmed(entry.get("model"));
    if provider.is_empty() || model.is_empty() || provider_switched_off(config, &provider) {
        return None;
    }
    Some(MaintainerRoute {
        provider,
        model,
        effort: maintainer_effort(entry.get("effort")),
        fast: entry.get("fast") == Some(&Value::Bool(true)),
        account: route_account(entry),
        model_parameters: entry.get("modelParameters").cloned(),
    })
}

pub(super) fn agent_can_fallback(error: &AgentAskError) -> bool {
    let (AgentAskError::Failed(error) | AgentAskError::OutputLimit(error)) = error else { return true };
    match classify_notice_reason(error) {
        "quota_exhausted" | "rate_limited" | "overloaded" | "auth" | "permission" | "billing" | "entitlement" | "transient" => true,
        "unknown" => names_unavailable_model(error),
        _ => false,
    }
}

pub(super) enum MaintenanceCall<'a> {
    Title {
        session_id: &'a str,
    },
    Heartbeat,
    /// The difficulty of one message of `session_id`.
    Judge {
        session_id: &'a str,
    },
}

/// Why a maintenance call made nothing; `unusable` when every route answered, each with an unusable title (asking again
/// sends the same request for the same answer), rather than failing in a way a later try may not.
pub(super) struct MaintenanceFailure {
    pub message: String,
    pub unusable: bool,
}

impl From<String> for MaintenanceFailure {
    fn from(message: String) -> Self {
        Self { message, unusable: false }
    }
}

impl MaintenanceCall<'_> {
    pub(super) async fn send(
        &self,
        deps: &SummaryDeps,
        routes: &[MaintainerRoute],
        system: &str,
        user: &str,
        max_output_tokens: u32,
        cancel: &CancellationToken,
    ) -> Result<(String, String), MaintenanceFailure> {
        let (thread, turn, label, source_type) = match self {
            Self::Title { session_id } => (*session_id, "title", "Session title", "session-title"),
            Self::Heartbeat => ("heartbeat", "heartbeat", "Heartbeat", ""),
            Self::Judge { session_id } => (*session_id, "judge", "Judge model", "effort-judge"),
        };
        let mut last_error = String::new();
        let (mut unusable, mut other) = (false, false);
        for route in routes {
            if cancel.is_cancelled() {
                return Err(AgentError::Aborted.to_string().into());
            }
            let effort = mixdog_js::js_trim(&route.effort);
            let effort = if effort.is_empty() { "low" } else { effort };
            let provider = match deps.facts.sender(Some(&Map::new()), &route.provider).await {
                Ok(Some(RouteSender::Provider(provider))) => provider,
                Ok(Some(RouteSender::Agent(agent))) => {
                    let started_at = deps.clock.now_ms();
                    let answer = match agent.ask_routed(&route.model, Some(effort), system, user).await {
                        Ok(answer) => answer,
                        Err(AgentAskError::OutputLimit(_)) if matches!(self, Self::Title { .. }) => {
                            (last_error, unusable) = (cut_off(label), true);
                            continue;
                        }
                        Err(error) if agent_can_fallback(&error) => {
                            last_error = error.into_message();
                            other = true;
                            continue;
                        }
                        Err(error) => return Err(error.into_message().into()),
                    };
                    deps.record_acp_completion(
                        AcpUsageScope {
                            provider: &route.provider,
                            model: &route.model,
                            session_id: matches!(self, Self::Title { .. } | Self::Judge { .. }).then_some(thread),
                            owner_session_id: None,
                            source_type,
                            started_at,
                        },
                        &answer,
                    )
                    .await;
                    let stop = answer.stop_reason.as_deref().map(|reason| StopReason::Other(reason.to_owned()));
                    match self.unusable(&answer.text, false, stop.as_ref(), label) {
                        Some(error) => (last_error, unusable) = (error, true),
                        None => return Ok((answer.text, route.model.clone())),
                    }
                    continue;
                }
                Ok(None) => {
                    last_error = format!("{label} provider is unavailable: {}", route.provider);
                    other = true;
                    continue;
                }
                Err(error) if classify_notice_reason(&error) == "aborted" => return Err(error.into()),
                Err(error) => {
                    (last_error, other) = (error, true);
                    continue;
                }
            };
            let (mut options, prompt_cache) = match self {
                Self::Title { session_id } => {
                    let wire = call_wire(&*provider, &route.model).await;
                    (title_options(&route.provider, &route.model, wire.as_deref(), session_id), PromptCache::Route)
                }
                Self::Heartbeat => (RequestOptions::default(), PromptCache::Off),
                Self::Judge { session_id } => (
                    RequestOptions {
                        usage_session_id: Some((*session_id).to_owned()).filter(|id| !id.is_empty()),
                        source_type: Some(source_type.to_owned()),
                        ..RequestOptions::default()
                    },
                    PromptCache::Off,
                ),
            };
            options.account_pin.clone_from(&route.account);
            if let Some(Value::Object(mut parameters)) = route.model_parameters.clone() {
                if let Some(Value::Object(cache)) = options.model_parameters {
                    parameters.extend(cache);
                }
                options.model_parameters = Some(Value::Object(parameters));
            }
            let one_shot = deps.one_shot(ThreadId::from(thread), TurnId::from(turn), provider, cancel.clone()).with_options(options);
            let call = OneShotCall {
                model: route.model.clone(),
                max_output_tokens: Some(max_output_tokens),
                max_output_tokens_at_most: None,
                fast: route.fast,
                shape: CallShape {
                    request_kind: None,
                    effort: effort.to_owned(),
                    retry_529: false,
                    prompt_cache,
                    single_attempt: matches!(self, Self::Judge { .. }),
                    task: None,
                },
            };
            match one_shot.call_prompt(&call, system, user).await {
                Ok(out) => match self.unusable(&out.text, out.cut, out.stop.as_ref(), label) {
                    Some(error) => (last_error, unusable) = (error, true),
                    None => return Ok((out.text, route.model.clone())),
                },
                Err(AgentError::Provider(error)) if matches!(route_fallback_verdict(&error), RouteVerdict::Hop) => {
                    (last_error, other) = (mixdog_ai::service::error_text::provider_cause_text(&error), true);
                }
                Err(error) => return Err(error.to_string().into()),
            }
        }
        Err(MaintenanceFailure { message: last_error, unusable: unusable && !other })
    }

    /// Why a title answer is no title, so the next route is asked: the output cap or a broken stream stopped it (a
    /// fragment, often ending in half a character the provider decoded as U+FFFD), or it holds U+FFFD anyway.
    fn unusable(&self, text: &str, cut: bool, stop: Option<&StopReason>, label: &str) -> Option<String> {
        if !matches!(self, Self::Title { .. }) {
            return None;
        }
        if cut || is_output_limit(stop) {
            return Some(cut_off(label));
        }
        text.contains('\u{FFFD}').then(|| format!("{label} answer holds an undecodable character"))
    }
}

fn cut_off(label: &str) -> String {
    format!("{label} answer was cut off before it ended")
}
