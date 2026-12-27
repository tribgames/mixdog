//! The helper's pointer-progress lines relayed to the desktop's overlay (`backend/host-worker-process.ts:73-76`).
//!
//! The overlay is Electron's: it draws the agent's arrow and, while it does, the helper hides the real pointer. So the core asks
//! for progress only when a desktop that serves Computer can draw it, and carries each line there as `host/computer/pointerFeedback`.

use std::sync::Arc;
use std::time::Duration;

use mixdog_core_api::HostCapability;
use mixdog_core_api::HostChannel;
use mixdog_core_api::ids::Method;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;

/// The prefix of a helper's pointer line (`native/mixdog-computer/src/protocol.rs` `POINTER_MARKER`).
pub(super) const LINE_MARKER: &str = "@@MIXDOG_POINTER@@";
const METHOD: &str = "host/computer/pointerFeedback";
/// The desktop answers `null` at once; an event it leaves longer than this is lost rather than holding the ones behind it.
const SEND_TIMEOUT: Duration = Duration::from_millis(2000);
/// The most events one request carries.
const BATCH: usize = 64;

/// Actions whose helper streams pointer progress while they run (`worker-pool.ts` `POINTER_FEEDBACK_ACTIONS`).
const POINTER_ACTIONS: [&str; 17] = [
    "click",
    "invoke",
    "set_value",
    "toggle",
    "double_click",
    "right_click",
    "middle_click",
    "triple_click",
    "mouse_down",
    "mouse_up",
    "mouse_move",
    "drag",
    "scroll",
    "key",
    "key_down",
    "key_up",
    "type",
];

/// Progress phases an event may claim; anything else is not a phase the overlay paints (`POINTER_PROGRESS_PHASES`).
const PHASES: [&str; 7] = ["move", "prepare", "press", "release", "drag", "scroll", "type"];

/// Whether the overlay can draw the agent's arrow: the desktop serves Computer, whose Electron process owns the overlay and
/// shows it for every session that is driving the desktop (`publishPointerProgress`). Without one the helper must neither
/// stream progress nor hide the real pointer.
pub(super) fn wants_feedback(desktop: Option<&Arc<dyn HostChannel>>) -> bool {
    desktop.is_some_and(|desktop| desktop.serves(HostCapability::Computer))
}

/// Asks the helper for pointer progress on a pointer action (a sequence step is read through its envelope) when the overlay can
/// draw it (`worker-pool.ts` `callPowerShell`: `pointerAction && onPointerProgress`). The answer always replaces what the request
/// carried, as there: the helper hides the real pointer on it, so no caller may ask for that without an overlay to draw the arrow.
pub(super) fn decorate(command: &mut Map<String, Value>, desktop: Option<&Arc<dyn HostChannel>>) {
    if asks(command, desktop) {
        command.insert("pointer_feedback".into(), Value::Bool(true));
    } else {
        command.shift_remove("pointer_feedback");
    }
}

/// The macOS / Linux line as Node wrote it: `pointer_feedback` is always present, `pointerAction && onPointerProgress`
/// (`worker-pool.ts` `callPowerShell`), so a read carries `false` as the recorded Linux sessions do.
pub(super) fn mark(command: &mut Map<String, Value>, desktop: Option<&Arc<dyn HostChannel>>) {
    let asked = asks(command, desktop);
    command.insert("pointer_feedback".into(), Value::Bool(asked));
}

/// Whether the request is a pointer action (a sequence step read through its envelope) the overlay can draw.
fn asks(command: &Map<String, Value>, desktop: Option<&Arc<dyn HostChannel>>) -> bool {
    let action = match command.get("action").and_then(Value::as_str) {
        Some("sequence_step") => command.get("step").and_then(|step| step.get("action")).and_then(Value::as_str),
        other => other,
    };
    action.is_some_and(|action| POINTER_ACTIONS.contains(&action)) && wants_feedback(desktop)
}

/// One pointer event as the overlay takes it, or None for a line that is not one the helper writes (`reportPointerProgress`):
/// finite coordinates, a boolean `held` and a known phase, which is a move or a drag by `held` when the line names none.
fn event(body: &str) -> Option<Value> {
    let line: Value = serde_json::from_str(body).ok()?;
    let finite = |key: &str| line.get(key).filter(|value| value.as_f64().is_some_and(f64::is_finite)).cloned();
    let held = line.get("held")?.as_bool()?;
    let phase = match line.get("phase") {
        None | Some(Value::Null) => {
            if held {
                "drag"
            } else {
                "move"
            }
        }
        Some(phase) => phase.as_str().filter(|phase| PHASES.contains(phase))?,
    };
    let mode = if line.get("mode").and_then(Value::as_str) == Some("foreground") { "foreground" } else { "background" };
    let mut event = json!({"x": finite("x")?, "y": finite("y")?, "held": held, "phase": phase, "mode": mode});
    if let Some(window) = line.get("window_id").and_then(Value::as_str).filter(|window| !window.is_empty()) {
        event["windowId"] = json!(window);
    }
    Some(event)
}

/// One helper's pointer relay. The events leave in the order the helper wrote them, from one task.
pub(super) struct Pointer {
    desktop: Option<Arc<dyn HostChannel>>,
    session: String,
    /// None where there is no runtime to run the relay on: the events are dropped.
    inbox: Option<mpsc::UnboundedSender<Value>>,
}

impl Pointer {
    /// The relay of `session`'s helper to `desktop`'s overlay.
    pub(super) fn new(desktop: Option<Arc<dyn HostChannel>>, session: &str) -> Self {
        let inbox = desktop.clone().zip(tokio::runtime::Handle::try_current().ok()).map(|(desktop, runtime)| {
            let (send, receive) = mpsc::unbounded_channel();
            runtime.spawn(serve(receive, desktop, session.to_owned()));
            send
        });
        Self { desktop, session: session.to_owned(), inbox }
    }

    /// One pointer line, without its prefix. A line that is not a pointer event, or one nobody can draw, is dropped without a word:
    /// the overlay is never a failure of the request.
    pub(super) fn on_line(&self, body: &str) {
        if !wants_feedback(self.desktop.as_ref()) {
            return;
        }
        if let (Some(event), Some(inbox)) = (event(body), &self.inbox) {
            // The overlay draws the arrow for an event it is sent: the next pointer action needs no prepare round trip.
            super::computer_pointer::mark_ready(&self.session);
            let _ = inbox.send(event);
        }
    }
}
/// Carries the events to the desktop, those that queued up while one request was out together.
async fn serve(mut inbox: mpsc::UnboundedReceiver<Value>, desktop: Arc<dyn HostChannel>, session: String) {
    while let Some(first) = inbox.recv().await {
        let mut events = vec![first];
        while events.len() < BATCH
            && let Ok(next) = inbox.try_recv()
        {
            events.push(next);
        }
        let params = json!({"sessionId": session, "events": events});
        // A relay the desktop could not carry means the overlay surface that draws the arrow is gone: the next pointer action asks for the arrow again.
        if !matches!(mixdog_rt::time::timeout(SEND_TIMEOUT, desktop.request(HostCapability::Computer, Method(METHOD), params)).await, Ok(Ok(_))) {
            super::computer_pointer::forget_ready(&session);
        }
    }
}
