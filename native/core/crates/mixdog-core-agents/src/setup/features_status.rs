//! The `features` domain of the setup tool's `status` (`featureStatus` of `setup-tool/executor.mjs`):
//! every built-in's switches, the three bridge-gated tools, Mixy's and bots' heartbeats, bot reactions and
//! the voice runtime. The same object is the `features` part of the `summary` domain.

use std::sync::Arc;

use async_trait::async_trait;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_config::config::Settings;
use mixdog_tools::orch::util::PortError;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use super::domain_settings::DomainCalls;
use super::domain_settings::refused;
use super::status::StatusReader;

/// `FEATURE_STATUS_KEYS` and `FEATURE_EXTRA_STATUS_KEYS`.
const KEYS: [&str; 2] = ["enabled", "installed"];
const AUTO_EFFORT_KEYS: [&str; 3] = ["supported", "ready", "installing"];
const JUDGE_KEYS: [&str; 4] = ["kind", "source", "route", "keySaved"];
const GIT_KEYS: [&str; 3] = ["localGitAvailable", "localGitUnavailableCode", "localGitUnavailableReason"];

/// `builtinFeatureActive(config, id)` for the bridge-gated tools (`browser`, `computer`,
/// `terminal`): the desktop's bridge is up (for `computer`, the user switch `desktop.computerControl` is on and a desktop claimed
/// `host.computer` or a helper resolves: no bridge file), or the `MIXDOG_FEATURE_*` override says so, and the
/// host registered the tool. The environment, the bridge files, the host claims and the tools are the host's.
pub trait FeatureActivity: Send + Sync {
    fn active(&self, id: &str) -> bool;
}

pub struct FeatureStatus {
    domains: Arc<dyn DomainCalls>,
    settings: Settings,
    activity: Arc<dyn FeatureActivity>,
}

impl FeatureStatus {
    pub fn new(domains: Arc<dyn DomainCalls>, settings: Settings, activity: Arc<dyn FeatureActivity>) -> Self {
        Self { domains, settings, activity }
    }

    /// `featureStatus(rt, getConfig)`.
    pub async fn status(&self) -> Result<Value, PortError> {
        let tools = self.domains.call("config/getToolModuleSettings", json!({})).await.map_err(refused)?;
        let mut out = Map::new();
        for (name, settings) in tools.as_object().into_iter().flatten() {
            let Some(fields) = settings.as_object() else {
                // Scalar settings (the instruction-files mode) pass through as they are.
                out.insert(name.clone(), settings.clone());
                continue;
            };
            let extra: &[&str] = match name.as_str() {
                "autoEffort" => &AUTO_EFFORT_KEYS,
                "git" => &GIT_KEYS,
                "autoEffortJudge" => &JUDGE_KEYS,
                _ => &[],
            };
            let kept: Map<String, Value> =
                fields.iter().filter(|(key, _)| KEYS.contains(&key.as_str()) || extra.contains(&key.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect();
            out.insert(name.clone(), Value::Object(kept));
        }
        for id in ["browser", "computer", "terminal"] {
            out.insert(id.into(), json!({ "active": self.activity.active(id) }));
        }
        let heartbeat = self.settings.heartbeat();
        let mut shown_heartbeat = json!({ "enabled": heartbeat["heartbeat"], "intervalMinutes": heartbeat["intervalMinutes"] });
        let bots: Vec<Value> = self
            .settings
            .heartbeat_bot_ids()
            .into_iter()
            .map(|id| json!({ "agent": id, "intervalMinutes": self.settings.bot_heartbeat(&id)["intervalMinutes"] }))
            .collect();
        if !bots.is_empty() {
            shown_heartbeat["bots"] = Value::Array(bots);
        }
        out.insert("heartbeat".into(), shown_heartbeat);
        out.insert("reactions".into(), json!({ "enabled": self.settings.reactions()["reactions"] }));
        let voice = self.domains.call("voice/getVoiceStatus", json!({})).await.map_err(refused)?;
        let flag = |key: &str| voice.get(key) == Some(&Value::Bool(true));
        let mut shown = Map::new();
        shown.insert("enabled".into(), Value::Bool(flag("enabled")));
        shown.insert("installed".into(), Value::Bool(flag("installed")));
        if let Some(components) = voice.get("components") {
            shown.insert("components".into(), components.clone());
        }
        shown.insert("installing".into(), Value::Bool(flag("busy")));
        shown.insert("vocabulary".into(), super::preferences::vocabulary_of(&voice));
        out.insert("voice".into(), Value::Object(shown));
        Ok(Value::Object(out))
    }
}

#[async_trait]
impl StatusReader for FeatureStatus {
    fn domains(&self) -> &'static [&'static str] {
        &["features"]
    }

    async fn read(&self, _domain: &str, _detail: bool, _thread: &ThreadId) -> Result<Value, PortError> {
        self.status().await
    }
}
