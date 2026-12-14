use std::sync::Arc;

use mixdog_agent::AgentError;
use mixdog_agent::one_shot::{CallShape, OneShot, OneShotCall, PromptCache};
use mixdog_agent::tools::ToolEnv;
use mixdog_ai::retry::StandardRetryDecider;
use mixdog_ai::service::admin_route::{find_preset, normalize_workflow_route, primary_route_fields, provider_switched_off, route_account};
use mixdog_ai::service::routes::execution_fallbacks;
use mixdog_core_api::domain::provider::RequestOptions;
use mixdog_core_api::domain::tool::SurfaceKind;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_config::config::{agent_disabled, agent_routes::route_of};
use mixdog_core_ports::ports::route_facts::{AgentAskError, RouteSender};
use mixdog_core_run::run_host::route_fallback::{RouteVerdict, names_unavailable_model, route_fallback_verdict};
use mixdog_core_session::session::failure_record::classify_notice_reason;
use mixdog_protocol::TurnId;
use mixdog_rt::CancellationToken;
use mixdog_services::bots::beat::maintainer::MaintainerRoute;
use serde_json::{Map, Value, json};

use super::retry::{RandomJitter, TimerWait};
use super::summary_host::{AcpUsageScope, MAINTAINER_ROLE, NoApprovals, SummaryDeps, trimmed};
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
        let routes = std::iter::once(route)
            .chain(fallbacks)
            .filter_map(|entry| {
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
                    account: route_account(&entry),
                    model_parameters: entry.get("modelParameters").cloned(),
                })
            })
            .collect();
        return Ok(routes);
    }
    Ok(Vec::new())
}

pub(super) fn agent_can_fallback(error: &AgentAskError) -> bool {
    let AgentAskError::Failed(error) = error else { return true };
    match classify_notice_reason(error) {
        "quota_exhausted" | "rate_limited" | "overloaded" | "auth" | "permission" | "billing" | "entitlement" | "transient" => true,
        "unknown" => names_unavailable_model(error),
        _ => false,
    }
}

pub(super) enum MaintenanceCall<'a> {
    Title { session_id: &'a str },
    Heartbeat,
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
    ) -> Result<(String, String), String> {
        let (thread, turn, label, source_type) = match self {
            Self::Title { session_id } => (*session_id, "title", "Session title", "session-title"),
            Self::Heartbeat => ("heartbeat", "heartbeat", "Heartbeat", ""),
        };
        let mut last_error = String::new();
        for route in routes {
            if cancel.is_cancelled() {
                return Err(AgentError::Aborted.to_string());
            }
            let effort = mixdog_js::js_trim(&route.effort);
            let effort = if effort.is_empty() { "low" } else { effort };
            let provider = match deps.facts.sender(Some(&Map::new()), &route.provider).await {
                Ok(Some(RouteSender::Provider(provider))) => provider,
                Ok(Some(RouteSender::Agent(agent))) => {
                    let started_at = deps.clock.now_ms();
                    let answer = match agent.ask_routed(&route.model, Some(effort), system, user).await {
                        Ok(answer) => answer,
                        Err(error) if agent_can_fallback(&error) => {
                            last_error = error.into_message();
                            continue;
                        }
                        Err(error) => return Err(error.into_message()),
                    };
                    deps.record_acp_completion(
                        AcpUsageScope {
                            provider: &route.provider,
                            model: &route.model,
                            session_id: matches!(self, Self::Title { .. }).then_some(thread),
                            owner_session_id: None,
                            source_type,
                            started_at,
                        },
                        &answer,
                    )
                    .await;
                    return Ok((answer.text, route.model.clone()));
                }
                Ok(None) => {
                    last_error = format!("{label} provider is unavailable: {}", route.provider);
                    continue;
                }
                Err(error) if classify_notice_reason(&error) == "aborted" => return Err(error),
                Err(error) => {
                    last_error = error;
                    continue;
                }
            };
            let tool_env = ToolEnv {
                thread_id: ThreadId::from(thread),
                turn_id: TurnId::from(turn),
                cwd: deps.data_dir.clone(),
                surface: SurfaceKind::Lead,
                io: deps.io,
                approvals: Arc::new(NoApprovals(deps.clock.clone())),
                files: deps.files.clone(),
                processes: deps.processes.clone(),
                progress: deps.progress.clone(),
                deadline_of: None,
                notify: None,
                review: None,
            };
            let (mut options, prompt_cache) = match self {
                Self::Title { session_id } => {
                    let wire = call_wire(&*provider, &route.model).await;
                    (title_options(&route.provider, &route.model, wire.as_deref(), session_id), PromptCache::Route)
                }
                Self::Heartbeat => (RequestOptions::default(), PromptCache::Off),
            };
            options.account_pin.clone_from(&route.account);
            if let Some(Value::Object(mut parameters)) = route.model_parameters.clone() {
                if let Some(Value::Object(cache)) = options.model_parameters {
                    parameters.extend(cache);
                }
                options.model_parameters = Some(Value::Object(parameters));
            }
            let one_shot = OneShot::standalone(
                deps.clock.clone(),
                Arc::new(RandomJitter),
                Arc::new(TimerWait),
                Arc::new(StandardRetryDecider),
                tool_env,
                provider,
                cancel.clone(),
            )
            .with_options(options);
            let call = OneShotCall {
                model: route.model.clone(),
                max_output_tokens: Some(max_output_tokens),
                max_output_tokens_at_most: None,
                fast: route.fast,
                shape: CallShape { request_kind: None, effort: effort.to_owned(), retry_529: false, prompt_cache },
            };
            match one_shot.call_prompt(&call, system, user).await {
                Ok(out) => return Ok((out.text, route.model.clone())),
                Err(AgentError::Provider(error)) if matches!(route_fallback_verdict(&error), RouteVerdict::Hop) => {
                    last_error = mixdog_ai::service::error_text::provider_cause_text(&error);
                }
                Err(error) => return Err(error.to_string()),
            }
        }
        Err(last_error)
    }
}
