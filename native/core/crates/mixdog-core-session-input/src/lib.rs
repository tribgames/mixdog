pub mod composer_image;
pub mod image_gate;
pub mod pending_resume;
pub mod prompt_submission;
pub mod staged_originals;
pub mod user_facts;
pub mod user_text;

/// What a turn submission's attachments meet before the message is accepted (`session-turns.mjs` `submitAdmitted`:
/// `preparePromptSubmissionForProvider`): `Err` is the text the submit is refused with (a PDF over 20 MiB, one the
/// parser rejects, one over 100 pages for a route that sends PDFs natively). `provider` is the thread's route.
#[async_trait::async_trait]
pub trait PromptIntake: Send + Sync {
    async fn admit(&self, thread: &mixdog_core_api::ids::ThreadId, provider: &str, params: &serde_json::Value) -> Result<(), String>;
}

/// An intake that takes every message (a composition without a document inspector).
pub struct AdmitAll;

#[async_trait::async_trait]
impl PromptIntake for AdmitAll {
    async fn admit(&self, _: &mixdog_core_api::ids::ThreadId, _: &str, _: &serde_json::Value) -> Result<(), String> {
        Ok(())
    }
}
