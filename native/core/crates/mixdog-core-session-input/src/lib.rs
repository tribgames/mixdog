pub mod composer_image;
pub mod image_gate;
pub mod pending_resume;
pub mod prompt_submission;
pub mod staged_originals;
pub mod user_facts;
pub mod user_text;

/// Why a submission's attachments refuse it, as the submit's answer.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct IntakeRefusal {
    /// The reason a client words or shows by; `None` for the refusals that are their text alone.
    pub code: Option<&'static str>,
    pub message: String,
}

impl From<String> for IntakeRefusal {
    fn from(message: String) -> Self {
        Self { code: None, message }
    }
}

/// What a turn submission's attachments meet before the message is accepted (`session-turns.mjs` `submitAdmitted`:
/// `preparePromptSubmissionForProvider`): `Err` is what the submit is refused with (a PDF over 20 MiB, one the
/// parser rejects, an audio or video file the model does not take).
/// `provider` and `model` are the route the turn goes on.
#[async_trait::async_trait]
pub trait PromptIntake: Send + Sync {
    async fn admit(&self, thread: &mixdog_core_api::ids::ThreadId, provider: &str, model: &str, params: &serde_json::Value) -> Result<(), IntakeRefusal>;

    /// The attached pictures of a message's `content` as large as the route's model reads them, where that is known: each a copy
    /// made from the original the composer handed over, whichever device its own smaller one comes from, and named beside it.
    /// Asked once a turn, before the message is first sent.
    async fn size_pictures(&self, thread: &mixdog_core_api::ids::ThreadId, provider: &str, model: &str, content: &mut serde_json::Value) {
        let _ = (thread, provider, model, content);
    }

    /// The stored prompt with each attached file as the model gets it: its content, or the path to read it from.
    async fn place(&self, thread: &mixdog_core_api::ids::ThreadId, prompt: serde_json::Value) -> serde_json::Value {
        let _ = thread;
        prompt
    }
}

/// An intake that takes every message (a composition without a document inspector).
pub struct AdmitAll;

#[async_trait::async_trait]
impl PromptIntake for AdmitAll {
    async fn admit(&self, _: &mixdog_core_api::ids::ThreadId, _: &str, _: &str, _: &serde_json::Value) -> Result<(), IntakeRefusal> {
        Ok(())
    }
}
