use mixdog_ai::providers::stepfun_peak::{STEPFUN_PEAK_PROVIDER, StepFunPeakPolicy};
use serde_json::{Map, Value};

use super::{Config, ConfigError};

pub struct ConfigStepFunPeakPolicy {
    config: Config,
}

impl ConfigStepFunPeakPolicy {
    pub fn new(config: Config) -> Self {
        Self { config }
    }

    pub async fn write(&self, policy: &StepFunPeakPolicy) -> Result<Value, ConfigError> {
        let policy = policy.to_value();
        let stored = policy.clone();
        self.config
            .update_agent(move |agent| {
                let providers = agent.entry("providers").or_insert_with(|| Value::Object(Map::new()));
                if !providers.is_object() {
                    *providers = Value::Object(Map::new());
                }
                let provider = providers.as_object_mut().expect("providers object").entry(STEPFUN_PEAK_PROVIDER).or_insert_with(|| Value::Object(Map::new()));
                if !provider.is_object() {
                    *provider = Value::Object(Map::new());
                }
                provider.as_object_mut().expect("provider object").insert("peakPolicy".into(), stored);
                Ok(())
            })
            .await?;
        Ok(policy)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::*;

    #[tokio::test]
    async fn peak_policy_write_preserves_other_stepfun_settings() {
        let dir = tempfile::tempdir().unwrap();
        let tokens = mixdog_rt::testing::tokens();
        let lanes = crate::config::ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io };
        let (config, _) =
            Config::open(dir.path().join("mixdog-config.json"), Arc::new(mixdog_core_api::mock::MockStatePublisher::default()), lanes).await.unwrap();
        config
            .update_agent(|agent| {
                agent.insert("providers".into(), json!({"stepfun":{"baseURL":"https://api.stepfun.ai/v1"}}));
                Ok(())
            })
            .await
            .unwrap();
        let policy = StepFunPeakPolicy::parse(&json!({"mode":"switch","alternate":{"provider":"openai","model":"gpt-5"}})).unwrap();
        let stored = ConfigStepFunPeakPolicy::new(config.clone()).write(&policy).await.unwrap();
        assert_eq!(stored, policy.to_value());
        let agent = config.agent();
        assert_eq!(agent["providers"]["stepfun"]["baseURL"], json!("https://api.stepfun.ai/v1"));
        assert_eq!(agent["providers"]["stepfun"]["peakPolicy"], stored);
    }
}
