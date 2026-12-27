//! The phone push of a held request (push-notifier.ts `heldRequestPushText` and `onHeldRequest`,
//! fed by `notifyHeldRequest` of held-request-host.mjs): it names the waiting agent and nothing
//! else, never the tool, its arguments or any text of the request.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use mixdog_js::slice_utf16;

use super::decision::{Conversation, DESKTOP_HOLD_MS, SessionFields};
use super::engine::{NotificationEngine, PushRequest, PushSchedule};
use super::service::{AudienceSource, PushSink};

/// The title of every held-request push (`title: 'Mixdog'`).
pub const HELD_PUSH_TITLE: &str = "Mixdog";
/// `String(agentName || 'Mixy').slice(0, 60)`: the name clip, in UTF-16 units.
const NAME_UNITS: usize = 60;
const DEFAULT_NAME: &str = "Mixy";

/// What `notifyHeldRequest` hands the notifier: ids and the agent's name only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldRequestEvent {
    /// The owning agent's home thread: a tap opens it.
    pub session_id: String,
    pub agent_id: String,
    pub agent_name: String,
    pub request_id: String,
}

/// The whole text of a held-request push. The name is not Markdown-processed and takes no
/// particle: `ann` waits as `ann가 승인을 기다립니다`. A name cut inside a surrogate pair ends in
/// U+FFFD, which is what JavaScript's UTF-8 encoders write for the half pair.
pub fn held_request_push_text(agent_name: &str) -> String {
    let name = if agent_name.is_empty() { DEFAULT_NAME } else { agent_name };
    format!("{}가 승인을 기다립니다", slice_utf16(name, NAME_UNITS))
}

/// The desktop service's held-request notifier: asks who is listening, plans the push and hands it to the
/// relay. A device whose PC-in-use preference holds it waits `DESKTOP_HOLD_MS`, then gets it unless
/// the notifier was switched off meanwhile; a request is never "seen on screen", so nothing else
/// cancels the hold.
pub struct HeldPushNotifier {
    engine: Arc<NotificationEngine>,
    audience: Arc<dyn AudienceSource>,
    sink: Arc<dyn PushSink>,
    /// `isEnabled`: off once the host is closing.
    enabled: Arc<dyn Fn() -> bool + Send + Sync>,
    now_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// `onError`: `[mixdog-remote-push] <detail>` in the daemon log.
    log: Arc<dyn Fn(&str) + Send + Sync>,
}

impl HeldPushNotifier {
    pub fn new(
        engine: Arc<NotificationEngine>,
        audience: Arc<dyn AudienceSource>,
        sink: Arc<dyn PushSink>,
        enabled: Arc<dyn Fn() -> bool + Send + Sync>,
        now_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
        log: Arc<dyn Fn(&str) + Send + Sync>,
    ) -> Arc<Self> {
        Arc::new(Self { engine, audience, sink, enabled, now_ms, log })
    }

    /// `onHeldRequest`: the push runs on its own task, so the hold never waits for a phone. Called
    /// from inside the runtime (the hold that asks for it is an async call).
    pub fn notify(self: &Arc<Self>, held: HeldRequestEvent) {
        if !(self.enabled)() {
            return;
        }
        let this = Arc::clone(self);
        tokio::spawn(async move { this.deliver(&held).await });
    }

    async fn send(&self, request: &PushRequest) {
        if let Err(detail) = self.sink.push(request).await {
            (self.log)(&format!("[mixdog-remote-push] {detail}"));
        }
    }

    async fn deliver(&self, held: &HeldRequestEvent) {
        let conversation = Conversation::of(&held.session_id, &SessionFields::default());
        let audience = self.audience.audience(&held.session_id).await;
        let plan = self.engine.on_held_request(held, &conversation, &audience, (self.now_ms)());
        let mut waiting = HashSet::new();
        for request in &plan.pushes {
            match request.schedule {
                PushSchedule::Now => self.send(request).await,
                PushSchedule::HoldUntil(_) => {
                    waiting.insert(request.device_id.clone());
                }
            }
        }
        if waiting.is_empty() {
            return;
        }
        mixdog_rt::time::sleep(Duration::from_millis(DESKTOP_HOLD_MS)).await;
        if !(self.enabled)() {
            return;
        }
        // The second look asks nothing of this PC's activity: the held devices hear it now.
        let mut audience = self.audience.audience(&held.session_id).await;
        audience.desktop_active = false;
        let plan = self.engine.on_held_request(held, &conversation, &audience, (self.now_ms)());
        for request in plan.pushes.iter().filter(|request| waiting.contains(&request.device_id)) {
            self.send(request).await;
        }
    }
}
