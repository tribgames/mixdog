use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;

use async_trait::async_trait;
use mixdog_core::run_host::workflow_surface::FeatureFacts;
use mixdog_core::run_host::workflow_surface::FeatureProbes;
use mixdog_core_session::session::thread_switches::SurfaceFailure;
use mixdog_rt::InteractiveIo;
use mixdog_scm::git_launch::git_on_path;

use crate::compose_domains::EnvReader;
use crate::compose_mcp::BridgeFeatures;

const GIT_PRESENCE_TTL_MS: i64 = 30_000;

pub struct HostFeatureProbes {
    bridges: Arc<dyn BridgeFeatures>,
    lane: InteractiveIo,
    env: EnvReader,
    clock: Arc<dyn mixdog_agent::env::Clock>,
    /// `{ pathValue, at, present }` of the last walk.
    git: Mutex<Option<(String, i64, bool)>>,
}

impl HostFeatureProbes {
    pub fn new(bridges: Arc<dyn BridgeFeatures>, lane: InteractiveIo, env: EnvReader, clock: Arc<dyn mixdog_agent::env::Clock>) -> Self {
        Self { bridges, lane, env, clock, git: Mutex::new(None) }
    }

    fn remembered(&self, path: &str) -> Option<bool> {
        let now = self.clock.now_ms();
        let memo = self.git.lock().unwrap_or_else(PoisonError::into_inner);
        memo.as_ref().filter(|(key, at, _)| key == path && now - at < GIT_PRESENCE_TTL_MS).map(|(_, _, present)| *present)
    }
}

#[async_trait]
impl FeatureProbes for HostFeatureProbes {
    async fn read(&self) -> Result<FeatureFacts, SurfaceFailure> {
        let path = (self.env)("PATH").unwrap_or_default();
        let git = match self.remembered(&path) {
            Some(present) => present,
            None => {
                let env = HashMap::from([("PATH".to_owned(), path.clone())]);
                let present = mixdog_core_base::support::on_lane_wait(self.lane, &mixdog_rt::CancellationToken::new(), move |_| git_on_path(Some(&env)))
                    .await
                    .map_err(|error| SurfaceFailure(format!("looking for git on PATH: {error}")))?;
                *self.git.lock().unwrap_or_else(PoisonError::into_inner) = Some((path, self.clock.now_ms(), present));
                present
            }
        };
        // A feature whose tool this core did not register (`computer` with no helper) is not up. The tool-deny gate still lets a
        // `MIXDOG_FEATURE_*` override outrank this fact, which allows a tool that does not exist.
        // Where the computer helper is, looked for now: a helper placed or removed since the last listing counts at this one.
        self.bridges.refresh().await;
        let up = |feature: &str| self.bridges.present(feature) && self.bridges.registered(feature);
        Ok(FeatureFacts { browser: up("browser"), computer: up("computer"), terminal: up("terminal"), visualize: up("visualize"), git })
    }
}
