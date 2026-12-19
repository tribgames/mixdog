//! The user's text for a built-in agent whose prompt is fixed in code (Maintainer, Web Search): its AGENT.md and
//! PERSONA.md overrides under `<data>/rules/agent`, read on the interactive-io lane at each call so an edit applies
//! to the next one.

use std::path::PathBuf;

use async_trait::async_trait;
use mixdog_rt::InteractiveIo;
use tokio_util::sync::CancellationToken;

use crate::run_host::rules::{MAINTAINER_PERSONA_REL, MAINTAINER_REL, WEB_SEARCH_PERSONA_REL, WEB_SEARCH_REL, builtin_agent_user_text};

#[derive(Clone)]
pub struct BuiltinAgentPrompt {
    data_dir: PathBuf,
    io: InteractiveIo,
    agent_rel: &'static str,
    persona_rel: &'static str,
}

impl BuiltinAgentPrompt {
    pub fn maintainer(data_dir: PathBuf, io: InteractiveIo) -> Self {
        Self { data_dir, io, agent_rel: MAINTAINER_REL, persona_rel: MAINTAINER_PERSONA_REL }
    }

    pub fn web_search(data_dir: PathBuf, io: InteractiveIo) -> Self {
        Self { data_dir, io, agent_rel: WEB_SEARCH_REL, persona_rel: WEB_SEARCH_PERSONA_REL }
    }

    /// The user's AGENT.md text and persona section; both empty when unreadable or absent.
    pub async fn read(&self) -> (String, String) {
        let this = self.clone();
        mixdog_core_base::support::on_lane(self.io, &CancellationToken::new(), move |_| {
            builtin_agent_user_text(&mixdog_core_prompt::prompt::source_files::LiveFiles, &this.data_dir, this.agent_rel, this.persona_rel)
        })
        .await
        .unwrap_or_default()
    }

    /// The Maintainer's additions: the user's instructions under their own heading, then the persona.
    pub async fn maintainer_additions(&self) -> String {
        let (body, persona) = self.read().await;
        let body = if body.is_empty() { body } else { format!("# Additional Instructions\n\n{body}") };
        [body, persona].into_iter().filter(|text| !text.is_empty()).collect::<Vec<_>>().join("\n\n")
    }
}

#[async_trait]
impl mixdog_tools::web::SearchInstructions for BuiltinAgentPrompt {
    async fn read(&self) -> (String, String) {
        BuiltinAgentPrompt::read(self).await
    }
}
