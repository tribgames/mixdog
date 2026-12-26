//! The production `EventSink`: a webhook event is delivered to the conversation set for it.
//!
//! Node: `injectAndRecord` (`channels/lib/worker-main.mjs:153-175`, the event queue's inject handler
//! `:198-201`) strips soft-warn markers from the content and sends the channel notification
//! `{ content, meta }`; in the daemon `createChannelSessionRouter`
//! (`session-runtime/services/channel-session-router.mjs:10-34`) turns it into
//! `submitSession({ sessionId: getSessionId(), prompt: channelNotificationModelContent(params),
//! options: { source: 'channel', mode: 'task-notification', origin: 'channel' } })`. Here the submit is the
//! session directory's one task-notification queue path (`queue_channel_notification`).
//!
//! A delivery that cannot happen fails the event, never counts as injected: the pipeline tries it again and then files it as
//! failed, or files it at once when no conversation is set, since nothing changes by waiting.

use std::sync::Arc;
use std::sync::LazyLock;

use async_trait::async_trait;
use mixdog_core::run_host::compose_parts::LateDirectory;
use mixdog_js::JsRegex;
use mixdog_protocol::ThreadId;

use crate::event_pipeline::EventSink;
use crate::event_pipeline::InjectFailure;

/// `SOFT_WARN_RE` (`runtime/agent/orchestrator/tool-loop-guard.mjs:14-15`), evaluated as the same ES pattern.
static SOFT_WARN: LazyLock<JsRegex> = LazyLock::new(|| {
    JsRegex::new_static(
        r"⚠\s+(?:Tool-loop|Repeated-tool|Repeated-input|Tool-budget|Same-file\s+multi-chunk|Same-file\s+reads|Same-slice\s+reads|Edit-miss|Mixed-tool|Bash\s+file-lookup|Iteration|0-match)\([^\n]*\n?|⚠\s+(?:(?:Tool-loop|Repeated-tool|Repeated-input|Tool-budget|Same-file\s+multi-chunk|Same-file\s+reads|Same-slice\s+reads|Edit-miss|Mixed-tool|Bash\s+file-lookup|Iteration)\s+soft-warn|0-match\s+(?:family-switch\s+advisory|ESCALATED))[\s\S]*?(?:\n\s*\n|$)",
        "g",
    )
});

/// `stripSoftWarns` (`tool-loop-guard.mjs:17-20`).
pub fn strip_soft_warns(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    SOFT_WARN.replace_all_with(text, |_| String::new())
}

/// The options of `injectAndRecord(content, options)` that reach the model.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InjectOptions {
    pub instruction: Option<String>,
    /// `options.silent_to_agent === true` (`worker-main.mjs:172-174`): dropped, never sent.
    pub silent_to_agent: bool,
}

/// The `params` of `notifications/claude/channel` as far as the model sees them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChannelNotification {
    pub content: String,
    pub instruction: Option<String>,
}

/// `injectAndRecord` (`worker-main.mjs:153-175`); `None` when the ping is silent.
pub fn inject_and_record(content: &str, options: &InjectOptions) -> Option<ChannelNotification> {
    let content = strip_soft_warns(content);
    if options.silent_to_agent {
        return None;
    }
    Some(ChannelNotification { content, instruction: options.instruction.clone().filter(|i| !i.is_empty()) })
}

/// `channelNotificationModelContent` (`runtime/shared/channel-notification-routing.mjs:1-7`); the
/// `silent_to_agent` meta is already consumed by [`inject_and_record`].
pub fn model_content(notification: &ChannelNotification) -> String {
    let instruction = notification.instruction.as_deref().map_or("", mixdog_js::js_trim);
    if instruction.is_empty() { mixdog_js::js_trim(&notification.content).to_owned() } else { instruction.to_owned() }
}

/// `getSessionId` of the router (`channel-session-router.mjs:10`).
pub type SessionIdFn = Arc<dyn Fn() -> Option<ThreadId> + Send + Sync>;

/// The daemon's `getSessionId: () => null` (`standalone/daemon.mjs:924-929`, "channel-remote session
/// pinning is retired"): no conversation is set, so text from outside starts no turn anywhere.
pub fn daemon_session_id() -> Option<ThreadId> {
    None
}

#[derive(Clone, Debug, thiserror::Error, PartialEq, Eq)]
pub enum SubmitError {
    /// `typeof service?.submitSession !== 'function'`.
    #[error("no session service")]
    NoService,
    #[error("{0}")]
    Refused(String),
}

/// `getSessionService().submitSession` for a channel notification.
#[async_trait]
pub trait ChannelSessions: Send + Sync {
    async fn submit(&self, thread: &ThreadId, prompt: &str) -> Result<(), SubmitError>;
}

/// The session directory, once the composition has bound it.
pub struct DirectorySessions(pub Arc<LateDirectory>);

#[async_trait]
impl ChannelSessions for DirectorySessions {
    async fn submit(&self, thread: &ThreadId, prompt: &str) -> Result<(), SubmitError> {
        let directory = self.0.directory().ok_or(SubmitError::NoService)?;
        if directory.queue_channel_notification(thread, prompt.to_owned()).await {
            Ok(())
        } else {
            Err(SubmitError::Refused("the thread did not accept the notification".into()))
        }
    }
}

/// Why a notification was not delivered.
#[derive(Debug, PartialEq, Eq)]
pub enum RouteError {
    /// No conversation takes it, now or later.
    NoSession,
    Unavailable {
        session: ThreadId,
    },
    Failed {
        session: ThreadId,
        source: SubmitError,
    },
}

impl std::fmt::Display for RouteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoSession => f.write_str("No conversation is set for this event."),
            Self::Unavailable { session } => write!(f, "channel session delivery unavailable session={}", session.as_str()),
            Self::Failed { session, source } => write!(f, "channel session delivery failed session={}: {source}", session.as_str()),
        }
    }
}

/// What a routed notification came to.
#[derive(Debug, PartialEq, Eq)]
pub enum Delivery {
    /// No model content: consumed, nothing submitted.
    Empty,
    Submitted(ThreadId),
}

/// `createChannelSessionRouter` for the channel method.
pub struct ChannelSessionRouter {
    session_id: SessionIdFn,
    sessions: Arc<dyn ChannelSessions>,
}

impl ChannelSessionRouter {
    pub fn new(session_id: SessionIdFn, sessions: Arc<dyn ChannelSessions>) -> Self {
        Self { session_id, sessions }
    }

    pub async fn route(&self, notification: &ChannelNotification) -> Result<Delivery, RouteError> {
        let prompt = model_content(notification);
        if prompt.is_empty() {
            return Ok(Delivery::Empty);
        }
        let session = (self.session_id)().filter(|id| !mixdog_js::js_trim(id.as_str()).is_empty());
        let Some(session) = session else { return Err(RouteError::NoSession) };
        let session = ThreadId::from(mixdog_js::js_trim(session.as_str()));
        match self.sessions.submit(&session, &prompt).await {
            Ok(()) => Ok(Delivery::Submitted(session)),
            Err(SubmitError::NoService) => Err(RouteError::Unavailable { session }),
            Err(source) => Err(RouteError::Failed { session, source }),
        }
    }
}

/// `EventSink` over the router: `injectAndRecord(' ', { type: 'webhook', instruction: prompt })`
/// (`channels/lib/event-queue.mjs:229-244`).
pub struct ChannelEventSink {
    router: ChannelSessionRouter,
}

impl ChannelEventSink {
    pub fn new(router: ChannelSessionRouter) -> Arc<Self> {
        Arc::new(Self { router })
    }

    /// The production wiring: the daemon's session function, the submit into the (late-bound) session directory.
    pub fn over_directory(directory: Arc<LateDirectory>) -> Arc<Self> {
        Self::new(ChannelSessionRouter::new(Arc::new(daemon_session_id), Arc::new(DirectorySessions(directory))))
    }
}

#[async_trait]
impl EventSink for ChannelEventSink {
    async fn inject(&self, _event: &str, prompt: &str) -> Result<(), InjectFailure> {
        let options = InjectOptions { instruction: Some(prompt.to_owned()), silent_to_agent: false };
        let Some(notification) = inject_and_record(" ", &options) else { return Ok(()) };
        match self.router.route(&notification).await {
            Ok(_) => Ok(()),
            Err(error @ RouteError::NoSession) => Err(InjectFailure::Never(error.to_string())),
            Err(error) => Err(InjectFailure::Later(error.to_string())),
        }
    }
}

impl std::error::Error for RouteError {}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    struct Sessions {
        refusal: Option<SubmitError>,
        submits: Mutex<Vec<(String, String)>>,
    }

    #[async_trait]
    impl ChannelSessions for Sessions {
        async fn submit(&self, thread: &ThreadId, prompt: &str) -> Result<(), SubmitError> {
            self.submits.lock().unwrap().push((thread.as_str().to_owned(), prompt.to_owned()));
            self.refusal.clone().map_or(Ok(()), Err)
        }
    }

    async fn injected(session: SessionIdFn, refusal: Option<SubmitError>) -> (Result<(), InjectFailure>, Vec<(String, String)>) {
        let sessions = Arc::new(Sessions { refusal, submits: Mutex::default() });
        let sink = ChannelEventSink::new(ChannelSessionRouter::new(session, sessions.clone()));
        let answer = sink.inject("event:ci", "red").await;
        let submits = sessions.submits.lock().unwrap().clone();
        (answer, submits)
    }

    #[tokio::test]
    async fn an_event_without_a_conversation_starts_no_turn_and_is_not_tried_again() {
        let (answer, submits) = injected(Arc::new(daemon_session_id), None).await;
        assert_eq!(answer, Err(InjectFailure::Never("No conversation is set for this event.".into())));
        assert!(submits.is_empty());
    }

    #[tokio::test]
    async fn an_event_no_chat_took_is_not_told_as_injected() {
        let chat: SessionIdFn = Arc::new(|| Some(ThreadId::from("sess_chat")));
        assert_eq!(injected(chat.clone(), None).await, (Ok(()), vec![("sess_chat".to_owned(), "red".to_owned())]));
        for refusal in [SubmitError::NoService, SubmitError::Refused("boom".into())] {
            assert!(matches!(injected(chat.clone(), Some(refusal.clone())).await.0, Err(InjectFailure::Later(_))), "{refusal}");
        }
    }
}
