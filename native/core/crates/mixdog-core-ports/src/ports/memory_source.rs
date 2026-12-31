//! `SessionSource` over the session runtime: the thread's model messages and cwd for the
//! current-session recall rows, its cwd, and the configured profile identity.
//!
//! The messages come from `thread/messages/read` (`{ messages: [...] }`), which the session
//! actor must serve; until it does the thread has no readable session and recall falls
//! through to memory.

use std::sync::Arc;

use async_trait::async_trait;
use mixdog_core_api::ids::ThreadId;
use mixdog_js::js_trim;
use mixdog_js::slice_utf16;
use mixdog_js::value_to_string;
use mixdog_services::memory::service::SessionData;
use mixdog_services::memory::service::SessionSource;
use mixdog_tools::orch::util::PortError;
use serde_json::Value;

use super::threads::ThreadState;

/// `PROFILE_TITLE_MAX` of `profile-config.cjs`.
const PROFILE_TITLE_MAX: usize = 64;

/// A thread's model messages (Node's `session.messages`).
#[async_trait]
pub trait ThreadMessages: Send + Sync {
    async fn messages(&self, thread: &ThreadId) -> Result<Vec<Value>, PortError>;

    /// [`messages`](Self::messages), each naming its stored item (`ingest_shape::ITEM_ID`) where the source knows it.
    async fn stored_messages(&self, thread: &ThreadId) -> Result<Vec<Value>, PortError> {
        self.messages(thread).await
    }

    /// The newest of the thread's messages, widened toward the oldest until one satisfies `wanted` or all are read: whether
    /// any message satisfies `wanted` is the same answer [`messages`](Self::messages) gives, read without the whole
    /// conversation when a recent message does.
    async fn messages_until(&self, thread: &ThreadId, wanted: &(dyn for<'v> Fn(&'v Value) -> bool + Sync)) -> Result<Vec<Value>, PortError> {
        let _ = wanted;
        self.messages(thread).await
    }
}

/// The live config document (`getConfig()`).
pub trait ConfigSource: Send + Sync {
    fn config(&self) -> Value;
}

/// `rt.config` is `loadConfig()`: the flat agent config, built from the file's `agent` section,
/// whose `profile` is the stored one, normalized (the recall normalizes it again, to the same
/// title).
impl ConfigSource for mixdog_core_config::config::Config {
    fn config(&self) -> Value {
        Value::Object(self.agent())
    }
}

pub struct SessionRecallSource {
    threads: Arc<dyn ThreadState>,
    messages: Arc<dyn ThreadMessages>,
    config: Arc<dyn ConfigSource>,
}

impl SessionRecallSource {
    pub fn new(threads: Arc<dyn ThreadState>, messages: Arc<dyn ThreadMessages>, config: Arc<dyn ConfigSource>) -> Self {
        Self { threads, messages, config }
    }
}

/// `String(raw.title ?? raw.name ?? '').trim().slice(0, 64)` of `normalizeProfileConfig`.
fn profile_title_of(profile: &Value) -> String {
    let Some(raw) = profile.as_object() else { return String::new() };
    let text = ["title", "name"].iter().find_map(|key| raw.get(*key).filter(|v| !v.is_null())).map(value_to_string).unwrap_or_default();
    js_trim(&slice_utf16(js_trim(&text), PROFILE_TITLE_MAX)).to_owned()
}

#[async_trait]
impl SessionSource for SessionRecallSource {
    async fn session(&self, thread_id: Option<&str>) -> Option<SessionData> {
        let thread = ThreadId::from(thread_id.filter(|id| !id.is_empty())?);
        self.threads.header(&thread).await.ok()?;
        let messages = self.messages.stored_messages(&thread).await.ok()?;
        Some(SessionData { id: thread.as_str().to_owned(), messages })
    }

    /// `rt.currentCwd`: the thread's working directory.
    async fn current_cwd(&self, thread_id: Option<&str>) -> Option<String> {
        let thread = ThreadId::from(thread_id.filter(|id| !id.is_empty())?);
        let header = self.threads.header(&thread).await.ok()?;
        header.get("cwd").and_then(Value::as_str).filter(|cwd| !cwd.is_empty()).map(str::to_owned)
    }

    async fn profile_title(&self) -> String {
        let config = self.config.config();
        let stored = config.get("profile").filter(|v| !v.is_null()).or_else(|| config.pointer("/agent/profile"));
        stored.map(profile_title_of).unwrap_or_default()
    }
}
