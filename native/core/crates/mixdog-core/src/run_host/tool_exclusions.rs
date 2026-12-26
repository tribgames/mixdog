use std::sync::Arc;
use std::sync::OnceLock;
use std::sync::Weak;

use mixdog_agent::env::RunEvent;
use mixdog_agent::env::RunObserver;
use mixdog_agent::env::Stage;
use mixdog_agent::env::Tone;
use mixdog_agent::run::DroppedTool;
use mixdog_core_api::domain::provider::ToolExclusionSink;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_session::session::ExcludedTool;
use mixdog_core_session::session::SessionDirectory;
use mixdog_core_session::session::SessionToolExclusions;
use mixdog_store::schema::record::Header;
use serde_json::Value;
use serde_json::json;

/// The run's observer, known once the factory has built the turn's gate.
pub type ObserverSlot = Arc<OnceLock<Arc<dyn RunObserver>>>;

/// The gate reads the session's tool surface per call: re-derive it from the exclusions now.
fn refresh_surface(directory: &Weak<SessionDirectory>, thread: &ThreadId) {
    let Some(handle) = directory.upgrade().and_then(|directory| directory.handle(thread)) else { return };
    if let Err(error) = handle.refresh_surface() {
        tracing::warn!(thread = %thread.as_str(), ?error, "tool surface refresh after an exclusion change was not queued");
    }
}

/// `opts.onToolExcluded = (e) => recordProviderToolExclusion(session, e, opts.onStageChange)`:
/// records the report, shows the notice (tone `warn`) the first time the tool is excluded, and
/// re-derives the surface so a call of the tool is answered with why.
pub fn sink(exclusions: Arc<SessionToolExclusions>, thread: ThreadId, observer: ObserverSlot, directory: Weak<SessionDirectory>) -> ToolExclusionSink {
    ToolExclusionSink(Arc::new(move |report| {
        let tool = ExcludedTool { name: report.name, pointer: report.pointer, reason: report.reason };
        let payload = tool.notice_payload();
        if let Some(message) = exclusions.record(&thread, tool)
            && let Some(observer) = observer.get()
        {
            observer.event(RunEvent::Stage(Stage::CodedNotice { message, tone: Tone::Warn, notice: payload }));
        }
        refresh_surface(&directory, &thread);
    }))
}

/// `RunConfig.request_begin`: `beginProviderToolExclusions` before each provider attempt of the
/// turn (the loop calls it, so a route hop is covered): the exclusions describe the latest request.
pub fn request_begin(exclusions: Arc<SessionToolExclusions>, thread: ThreadId, directory: Weak<SessionDirectory>) -> Arc<dyn Fn() + Send + Sync> {
    Arc::new(move || {
        exclusions.begin_request(&thread);
        refresh_surface(&directory, &thread);
    })
}

/// `RunConfig.tool_dropped`: `dropSessionTool`, so the session's later turns on that wire family leave the tool out from their first
/// request. `header` is the route the turn began on; a route hop moved the run off it when the provider differs.
pub fn dropped(
    exclusions: Arc<SessionToolExclusions>,
    thread: ThreadId,
    header: &Header,
    directory: Weak<SessionDirectory>,
) -> Arc<dyn Fn(&DroppedTool) + Send + Sync> {
    let began_on: Header =
        ["provider", "model", "wireRoute"].into_iter().filter_map(|key| header.get(key).map(|value| (key.to_owned(), value.clone()))).collect();
    Arc::new(move |dropped| {
        let tool = ExcludedTool { name: dropped.name.clone(), pointer: String::new(), reason: dropped.reason.clone() };
        let mut route = began_on.clone();
        if route.get("provider").and_then(Value::as_str) != Some(dropped.provider.as_str()) {
            route = [("provider", &dropped.provider), ("model", &dropped.model)].into_iter().map(|(key, value)| (key.to_owned(), json!(value))).collect();
        }
        // The run told the user of the drop itself.
        let _ = exclusions.drop_tool(&thread, &route, tool);
        refresh_surface(&directory, &thread);
    })
}
