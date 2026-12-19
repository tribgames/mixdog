//! A turn's `RunSettings`: the config-backed part (`ConfigSeams::run_settings`) merged with what the
//! route, the provider and the turn itself decide. One function, [`merge_settings`], so every field has
//! one origin (`compose-seams.md`, "RunSettings: origins").

use std::sync::Arc;

use mixdog_agent::attachments::AttachmentText;
use mixdog_agent::compact::tool_schema::{RequestTools, estimate_request_reserve_tokens};
use mixdog_agent::limits::TurnLimits;
use mixdog_core_api::domain::provider::{ProviderAdapter, ToolDefinition};
use mixdog_core_api::ids::ThreadId;
use mixdog_store::schema::record::Header;
use serde_json::Value;

use super::assemble::RunSettings;
use mixdog_core_run::run_host::hop_host::HopWiring;

type MediaTextFactory = dyn Fn(&Value) -> Arc<dyn mixdog_agent::text_only::MediaText> + Send + Sync;
fn header_is_heartbeat(header: &Header) -> bool {
    header.get("heartbeat") == Some(&Value::Bool(true))
        || header.get("isHeartbeat") == Some(&Value::Bool(true))
        || header.get("routineKind").and_then(Value::as_str) == Some("heartbeat")
}

fn explicit_header_limits(header: &Header) -> Option<TurnLimits> {
    let obj = header.get("turnLimits").and_then(Value::as_object);
    let max_tool_calls = obj.and_then(|o| o.get("maxToolCalls")).or_else(|| header.get("maxToolCalls")).and_then(Value::as_u64).filter(|n| *n > 0);
    let max_tool_rounds = obj.and_then(|o| o.get("maxToolRounds")).or_else(|| header.get("maxToolRounds")).and_then(Value::as_u64).filter(|n| *n > 0);
    let wrap_up_at_ms = obj.and_then(|o| o.get("wrapUpAtMs")).or_else(|| header.get("wrapUpAtMs")).and_then(Value::as_i64);
    (max_tool_calls.is_some() || max_tool_rounds.is_some() || wrap_up_at_ms.is_some()).then_some(TurnLimits { max_tool_calls, wrap_up_at_ms, max_tool_rounds })
}

/// Single `TurnLimits` resolver shared by native (`merge_settings`) and outside/ACP turns:
/// explicit caller/config limits > header `turnLimits` > heartbeat (process mark or header); otherwise none.
pub fn resolve_turn_limits(explicit: Option<TurnLimits>, header: &Header, is_heartbeat_marked: bool, now_ms: i64) -> Option<TurnLimits> {
    if let Some(limits) = explicit {
        return Some(limits);
    }
    if let Some(limits) = explicit_header_limits(header) {
        return Some(limits);
    }
    (is_heartbeat_marked || header_is_heartbeat(header)).then(|| TurnLimits::heartbeat(now_ms))
}

/// `isHeartbeatSession(sessionId)` (`routine-trigger.mjs:98`): an in-process mark set when a heartbeat
/// session is created, not a stored field. Owner: whoever creates heartbeat sessions (WP-CHANNELS).
pub trait HeartbeatMarks: Send + Sync {
    fn is_heartbeat(&self, session_id: &str) -> bool;

    /// The bot whose check `session_id` runs; Mixy for a mark that names none.
    fn heartbeat_agent(&self, session_id: &str) -> Option<String> {
        self.is_heartbeat(session_id).then(|| mixdog_core_base::rooms::ids::MIXY_AGENT_ID.to_owned())
    }
}

impl HeartbeatMarks for mixdog_services::bots::HeartbeatSessions {
    fn is_heartbeat(&self, session_id: &str) -> bool {
        self.is_marked(session_id)
    }

    fn heartbeat_agent(&self, session_id: &str) -> Option<String> {
        self.agent_of(session_id)
    }
}

/// What the route's provider declares it can produce in one reply.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OutputCeilings {
    /// `provider.escalatedMaxTokens(model, opts, lastSendTools)`.
    pub escalated: Option<u32>,
    /// `opts.modelMaxOutputTokens`: the gateway's or the custom provider's per-model ceiling.
    pub model_max: Option<u32>,
}

/// Owner: WP-AI-SVC (provider adapter and catalog).
pub trait OutputCeilingSource: Send + Sync {
    fn ceilings(&self, provider: &str, model: &str, header: &Header) -> OutputCeilings;
}

/// The auto-effort settings (`ask-turn-auto-effort.mjs`). Owner: WP-CONFIG.
pub trait AutoEffortSource: Send + Sync {
    /// `autoEffortMode(config) === 'on'`: env `MIXDOG_AUTO_EFFORT`, else the builtin feature.
    fn mode_on(&self) -> bool;
    /// `autoEffortBaseSetting(config)`, the raw `autoEffortBase`.
    fn base_setting(&self) -> Option<Value>;
    /// `autoEffortStepsEnabled()`: env `MIXDOG_AUTO_EFFORT_STEPS` is not `off`.
    fn steps_enabled(&self) -> bool;
}

/// The sources of the fields the config does not hold.
pub struct SettingsSources {
    pub wiring: Arc<dyn HopWiring>,
    pub attachments: Arc<dyn AttachmentText>,
    /// The media layer of a session (`updated`: its row), whose extraction every route's files are lowered through.
    pub media: Option<Arc<MediaTextFactory>>,
    pub heartbeats: Arc<dyn HeartbeatMarks>,
    pub ceilings: Arc<dyn OutputCeilingSource>,
    pub auto_effort: Arc<dyn AutoEffortSource>,
    pub first_auto_effort: Option<Arc<super::auto_effort::TurnAutoEffort>>,
    /// Whether a route's model sees images (`pdfReadModes`); `None` takes every model as one that does.
    pub vision: Option<Arc<dyn mixdog_agent::env::ModelVision>>,
}

/// The turn the settings are for.
pub struct TurnFacts<'a> {
    pub thread: &'a ThreadId,
    pub header: &'a Header,
    pub provider: &'a Arc<dyn ProviderAdapter>,
    /// The session's stored rows before the turn's input (the effort configuration seed is read from them).
    pub prior: &'a [Value],
    /// The turn's prompt text, trimmed (`promptContentText(input.prompt)`).
    pub request: &'a str,
    /// True for a runtime-injected turn (`input.promptSource`).
    pub injected: bool,
    /// The tool definitions the request sends.
    pub tools: &'a [ToolDefinition],
    pub now_ms: i64,
}

fn text<'a>(header: &'a Header, key: &str) -> &'a str {
    header.get(key).and_then(Value::as_str).unwrap_or("")
}

/// `base` with the fields only the turn knows filled in.
/// `effort` is `(level, judged)` when Auto effort supplied a turn effort (`judged` is true only
/// when the judge model answered, never on fallback).
pub fn merge_settings(mut base: RunSettings, sources: &SettingsSources, turn: &TurnFacts<'_>, effort: Option<(&str, bool)>) -> RunSettings {
    let (provider, model) = (text(turn.header, "provider"), text(turn.header, "model"));
    // Effort and the text-only check: the route's wiring over the session row (header and stored messages).
    let mut updated = turn.header.clone();
    if let Some((effort, judged)) = effort {
        updated.insert("effort".into(), Value::String(effort.to_owned()));
        if judged {
            updated.insert("__effortJudged".into(), Value::Bool(true));
        }
    }
    updated.insert("messages".into(), Value::Array(turn.prior.to_vec()));
    let (effort, text_only) = sources.wiring.wiring(&Value::Object(updated), turn.provider);
    base.effort = effort;
    base.text_only = text_only;

    // Turn effort is judged once per user turn and held through its tool loop.
    base.step_auto_effort = None;

    let ceilings = sources.ceilings.ceilings(provider, model, turn.header);
    base.escalated_max_output_tokens = ceilings.escalated;
    base.model_max_output_tokens = ceilings.model_max;

    base.limits = resolve_turn_limits(base.limits, turn.header, sources.heartbeats.is_heartbeat(turn.thread.as_str()), turn.now_ms);
    base.attachments = Some(sources.attachments.clone());
    base.vision = sources.vision.clone();
    base.file_text = sources.media.as_ref().map(|media| {
        media(&Value::Object({
            let mut row = serde_json::Map::new();
            row.insert("id".into(), Value::String(turn.thread.as_str().to_owned()));
            row
        }))
    });

    // The request's reserve is what the tools sent cost (`estimateRequestReserveTokens`); no provider adds native tools.
    if let Some(compact) = base.compact.as_mut() {
        compact.request_reserve_tokens = estimate_request_reserve_tokens(&RequestTools { native: &[], defined: turn.tools });
    }
    base
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct Wiring;
    struct Marks(&'static str);
    impl HeartbeatMarks for Marks {
        fn is_heartbeat(&self, id: &str) -> bool {
            id == self.0
        }
    }
    struct Ceilings;
    impl OutputCeilingSource for Ceilings {
        fn ceilings(&self, provider: &str, model: &str, _: &Header) -> OutputCeilings {
            assert_eq!((provider, model), ("anthropic", "opus"));
            OutputCeilings { escalated: Some(64_000), model_max: Some(32_000) }
        }
    }
    struct Auto;
    impl AutoEffortSource for Auto {
        fn mode_on(&self) -> bool {
            true
        }
        fn base_setting(&self) -> Option<Value> {
            Some(json!(" HIGH "))
        }
        fn steps_enabled(&self) -> bool {
            true
        }
    }
    struct NoText;
    #[async_trait::async_trait]
    impl AttachmentText for NoText {
        async fn text_of(
            &self,
            _: &mixdog_core_api::domain::provider::ContentPart,
        ) -> Result<Option<String>, Box<mixdog_core_api::domain::provider::ProviderError>> {
            Ok(None)
        }
    }

    struct NullProvider {
        id: mixdog_protocol::ProviderId,
        codec: mixdog_core_api::domain::mock::MockCodec,
        policy: mixdog_core_api::domain::retry::RetryPolicy,
        keepalive: mixdog_core_api::domain::keepalive::KeepaliveSchedule,
    }
    impl NullProvider {
        fn new() -> Self {
            Self {
                id: mixdog_protocol::ProviderId::from("anthropic"),
                codec: mixdog_core_api::domain::mock::MockCodec,
                policy: mixdog_core_api::domain::retry::RetryPolicy::codex_default(),
                keepalive: mixdog_core_api::domain::keepalive::KeepaliveSchedule::SPEC,
            }
        }
    }
    #[async_trait::async_trait]
    impl ProviderAdapter for NullProvider {
        fn release_send(&self, _group: &str) {}
        fn id(&self) -> &mixdog_protocol::ProviderId {
            &self.id
        }
        fn codec(&self) -> &dyn mixdog_core_api::domain::provider::WireCodec {
            &self.codec
        }
        fn retry_policy(&self) -> &mixdog_core_api::domain::retry::RetryPolicy {
            &self.policy
        }
        fn keepalive(&self) -> &mixdog_core_api::domain::keepalive::KeepaliveSchedule {
            &self.keepalive
        }
        async fn attempt(
            &self,
            _: Arc<mixdog_core_api::domain::provider::ModelRequest>,
        ) -> Result<Box<dyn mixdog_core_api::domain::provider::ModelStream>, mixdog_core_api::domain::provider::ProviderError> {
            unreachable!("the settings never send")
        }
    }
    fn base() -> RunSettings {
        RunSettings {
            hidden_agent: true,
            agent_mode: true,
            limits: None,
            compact: Some(mixdog_agent::boundary::CompactSettings::default()),
            escalated_max_output_tokens: None,
            read_body_required: true,
            vision: None,
            effort: None,
            step_auto_effort: None,
            text_only: None,
            attachments: None,
            file_text: None,
            model_max_output_tokens: None,
            auto_clear: None,
        }
    }

    fn sources(heartbeat: &'static str) -> SettingsSources {
        SettingsSources {
            wiring: Arc::new(Wiring),
            attachments: Arc::new(NoText),
            media: None,
            heartbeats: Arc::new(Marks(heartbeat)),
            ceilings: Arc::new(Ceilings),
            auto_effort: Arc::new(Auto),
            first_auto_effort: None,
            vision: None,
        }
    }

    #[test]
    fn the_config_fields_stay_and_the_turn_fields_are_filled() {
        let header: Header = json!({ "provider": "anthropic", "model": "opus" }).as_object().unwrap().clone();
        let thread = ThreadId::from("t1");
        let provider: Arc<dyn ProviderAdapter> = Arc::new(NullProvider::new());
        let prior = [json!({ "role": "user" })];
        let turn = |injected| TurnFacts {
            thread: &thread,
            header: &header,
            provider: &provider,
            prior: &prior,
            request: "fix it",
            injected,
            tools: &[],
            now_ms: 1_000,
        };

        let merged = merge_settings(base(), &sources("other"), &turn(false), None);
        assert!(merged.hidden_agent && merged.agent_mode && merged.read_body_required, "the config's fields are kept");
        assert_eq!((merged.escalated_max_output_tokens, merged.model_max_output_tokens), (Some(64_000), Some(32_000)));
        assert!(merged.attachments.is_some() && merged.limits.is_none());
        // No effort configuration on the route: no step judging, whatever the setting says.
        assert!(merged.step_auto_effort.is_none());

        let heartbeat = merge_settings(base(), &sources("t1"), &turn(false), None);
        assert_eq!(heartbeat.limits, Some(TurnLimits { max_tool_calls: Some(8), wrap_up_at_ms: Some(61_000), max_tool_rounds: None }));

        let delegated_header: Header = json!({ "provider": "anthropic", "model": "opus", "owner": "agent" }).as_object().unwrap().clone();
        let delegated_turn = TurnFacts { header: &delegated_header, ..turn(false) };
        let delegated = merge_settings(base(), &sources("other"), &delegated_turn, None);
        assert_eq!(delegated.limits, None, "a delegated agent's turn has no limit of its own");

        let custom_header: Header =
            json!({ "provider": "anthropic", "model": "opus", "owner": "agent", "turnLimits": { "maxToolCalls": 42 } }).as_object().unwrap().clone();
        let custom_turn = TurnFacts { header: &custom_header, ..turn(false) };
        let custom = merge_settings(base(), &sources("other"), &custom_turn, None);
        assert_eq!(custom.limits, Some(TurnLimits { max_tool_calls: Some(42), wrap_up_at_ms: None, max_tool_rounds: None }));
    }

    /// `heartbeatTurnLimits` (`ask-turn-loop-options.mjs`): the limits ride the process mark, from marking to unmarking.
    #[test]
    fn the_real_marks_limit_only_a_marked_session_until_its_close_lands() {
        let header: Header = json!({ "provider": "anthropic", "model": "opus" }).as_object().unwrap().clone();
        let thread = ThreadId::from("t1");
        let provider: Arc<dyn ProviderAdapter> = Arc::new(NullProvider::new());
        let prior = [json!({ "role": "user" })];
        let turn =
            TurnFacts { thread: &thread, header: &header, provider: &provider, prior: &prior, request: "fix it", injected: false, tools: &[], now_ms: 5_000 };
        let marks = mixdog_services::bots::HeartbeatSessions::new();
        let sources = SettingsSources { heartbeats: marks.clone(), ..sources("") };

        assert!(merge_settings(base(), &sources, &turn, None).limits.is_none());
        marks.mark("t1");
        let limits = merge_settings(base(), &sources, &turn, None).limits;
        assert_eq!(limits, Some(TurnLimits { max_tool_calls: Some(8), wrap_up_at_ms: Some(65_000), max_tool_rounds: None }));
        marks.unmark("t1");
        assert!(merge_settings(base(), &sources, &turn, None).limits.is_none());
    }

    #[test]
    fn step_auto_effort_is_never_enabled_even_when_auto_and_effort_wiring_are_active() {
        struct WiredEffort;
        impl HopWiring for WiredEffort {
            fn wiring(
                &self,
                _: &Value,
                provider: &Arc<dyn ProviderAdapter>,
            ) -> (Option<mixdog_agent::effort::EffortWiring>, Option<mixdog_agent::text_only::TextOnlyInput>) {
                (
                    Some(mixdog_agent::effort::EffortWiring {
                        route: mixdog_agent::effort::EffortRoute {
                            provider: "anthropic".into(),
                            model: "opus".into(),
                            mode: Some(mixdog_agent::effort::EffortMode::Anthropic),
                            allowed: vec!["low".into(), "medium".into(), "high".into()],
                            seed: None,
                            wire: Arc::new(|effort| Some(effort.to_owned())),
                        },
                        adapter: Arc::new(mixdog_agent::effort::ProjectingAdapter::new(provider.clone())),
                    }),
                    None,
                )
            }
        }

        let header: Header = json!({ "provider": "anthropic", "model": "opus", "effortAuto": true }).as_object().unwrap().clone();
        let thread = ThreadId::from("t1");
        let provider: Arc<dyn ProviderAdapter> = Arc::new(NullProvider::new());
        let turn =
            TurnFacts { thread: &thread, header: &header, provider: &provider, prior: &[], request: "fix it", injected: false, tools: &[], now_ms: 1_000 };
        let sources = SettingsSources { wiring: Arc::new(WiredEffort), ..sources("") };
        let merged = merge_settings(base(), &sources, &turn, Some(("high", true)));
        assert!(merged.effort.is_some());
        assert!(merged.step_auto_effort.is_none(), "judged effort holds for the whole turn without per-step re-judging");
    }

    impl HopWiring for Wiring {
        fn wiring(
            &self,
            updated: &Value,
            _: &Arc<dyn ProviderAdapter>,
        ) -> (Option<mixdog_agent::effort::EffortWiring>, Option<mixdog_agent::text_only::TextOnlyInput>) {
            assert_eq!(updated["messages"], json!([{ "role": "user" }]), "the stored rows ride the session row");
            (None, None)
        }
    }
}
