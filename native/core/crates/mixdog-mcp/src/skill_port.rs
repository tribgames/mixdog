//! The real `SkillPort` of the `Skill` tool: the skill catalog and its gate, plus the two
//! things only the session knows — re-arming the skill's deferred tools for the thread and
//! reading the thread's live transcript.

use std::sync::Arc;

use async_trait::async_trait;
use mixdog_core_api::domain::common::AbsPath;
use mixdog_protocol::ThreadId;
use mixdog_protocol::TurnId;
use mixdog_tools::orch::skill::ArmNotice;
use mixdog_tools::orch::skill::LoadedSkill;
use mixdog_tools::orch::skill::SkillLookup;
use mixdog_tools::orch::skill::SkillPort;
use mixdog_tools::orch::util::PortError;

use crate::skill_catalog::CatalogError;
use crate::skill_catalog::SkillCatalog;
use crate::skill_catalog::SkillLoad;
use crate::skill_deps::SkillToolDependencies;
use crate::skill_state::body_present;
use crate::skills::SkillRefusal;
use crate::skills::SkillSource;

/// Makes a loaded skill's tool dependencies available to the thread (the deferred tools it
/// names, and the report of those it cannot get). Called on every load, a repeat load
/// included. It returns what the model is told of them; a thread that cannot be read or
/// written is an error, never "nothing armed".
#[async_trait]
pub trait DeferredToolArm: Send + Sync {
    async fn arm(&self, thread: &ThreadId, dependencies: &SkillToolDependencies) -> Result<ArmNotice, PortError>;
}

/// The live transcript of a thread.
#[async_trait]
pub trait TranscriptTexts: Send + Sync {
    /// The text of each user message the model will see, oldest first (the live turn's
    /// messages when a turn is running, else the thread's). A transcript that cannot be read
    /// is an error, never "no texts".
    async fn user_texts(&self, thread: &ThreadId) -> Result<Vec<String>, PortError>;
}

/// The session's own record of the skills its user invoked, each with the turn it was invoked in: a skill reserved for the
/// user stays loadable by the model for the rest of a conversation whose user invoked it, through compaction and resume,
/// and no longer once that turn left the conversation (a clear, a rewind or an undo that took it).
#[async_trait]
pub trait UserInvocations: Send + Sync {
    async fn invoked(&self, thread: &ThreadId) -> Result<Vec<String>, PortError>;
    async fn record(&self, thread: &ThreadId, name: &str, turn: &TurnId) -> Result<(), PortError>;
}

pub struct CatalogSkillPort {
    catalog: Arc<SkillCatalog>,
    arm: Arc<dyn DeferredToolArm>,
    transcript: Arc<dyn TranscriptTexts>,
    invocations: Arc<dyn UserInvocations>,
}

impl CatalogSkillPort {
    pub fn new(catalog: Arc<SkillCatalog>, arm: Arc<dyn DeferredToolArm>, transcript: Arc<dyn TranscriptTexts>, invocations: Arc<dyn UserInvocations>) -> Self {
        Self { catalog, arm, transcript, invocations }
    }
}

fn port_error(error: CatalogError) -> PortError {
    match error {
        CatalogError::Lane(mixdog_rt::SubmitWaitError::Cancelled) => PortError::Cancelled,
        CatalogError::Lane(_) => PortError::Unavailable { capability: "skills".to_owned(), message: error.to_string() },
        CatalogError::Dropped(_) | CatalogError::Read(_) => PortError::Failed { capability: "skills".to_owned(), message: error.to_string() },
    }
}

fn source_name(source: SkillSource) -> &'static str {
    match source {
        SkillSource::Global => "global",
        SkillSource::Plugin => "plugin",
        SkillSource::Builtin => "builtin",
    }
}

#[async_trait]
impl SkillPort for CatalogSkillPort {
    /// A skill reserved for the user loads on the model's call only once the user invoked it in this conversation, as
    /// the session recorded.
    async fn load(&self, thread: &ThreadId, name: &str, cwd: &AbsPath, by_user: Option<&TurnId>) -> Result<SkillLookup, PortError> {
        Ok(match self.catalog.load(name, cwd.as_path()).await.map_err(port_error)? {
            SkillLoad::Refused(refusal) => SkillLookup::Refused(refusal.to_string()),
            SkillLoad::NotFound => SkillLookup::NotFound,
            SkillLoad::Loaded(resource) => {
                let user_only = self.catalog.user_only(&resource.skill);
                if user_only && by_user.is_none() && !self.invocations.invoked(thread).await?.contains(&resource.skill.name) {
                    return Ok(SkillLookup::Refused(SkillRefusal::UserOnly(name.to_owned()).to_string()));
                }
                let notice = self.arm.arm(thread, &resource.skill.tool_dependencies).await?;
                if let Some(turn) = by_user.filter(|_| user_only) {
                    self.invocations.record(thread, &resource.skill.name, turn).await?;
                }
                SkillLookup::Loaded(LoadedSkill {
                    content: resource.body,
                    dir: Some(resource.dir),
                    source: source_name(resource.skill.source).to_owned(),
                    notice,
                })
            }
        })
    }

    async fn body_present(&self, thread: &ThreadId, body: &str) -> Result<bool, PortError> {
        Ok(body_present(self.transcript.user_texts(thread).await?, body))
    }
}
