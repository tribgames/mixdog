//! Calls of Mixdog tools the agent makes through the session's server, run as tasks beside the turn.

use super::*;
use mixdog_core_api::domain::tool::{BackgroundAsk, CallBackground};

/// A call of a Mixdog tool the agent made, as far as it got.
pub(super) type Running = std::pin::Pin<Box<dyn std::future::Future<Output = Handed> + Send>>;

pub(super) struct LaunchedAnswer {
    pub(super) ask: ToolAsk,
    pub(super) answer: Value,
    pub(super) aborted: bool,
}

/// Result of a finished launched call, handed back to the turn loop so its row is committed and (for MCP tool calls)
/// its answer is delivered with mid-turn steers once all concurrent calls finish.
pub(super) struct LaunchedResult {
    pub(super) row: ItemCommit,
    /// Loaded `<skill>` bodies returned by `Skill` / `skill_view` calls, committed as sourced `Source::Skill` rows.
    pub(super) skill_bodies: Vec<String>,
    /// Background task id and commit signal for a detached user-input call, so the task amends its provisional row
    /// strictly after commit and the turn blocks follow-up tool calls while the user has not answered yet.
    pub(super) committed: Option<(String, tokio::sync::oneshot::Sender<()>)>,
    pub(super) reply: Option<LaunchedAnswer>,
}

pub(super) fn is_skill_call(name: &str, arguments: &Value) -> bool {
    matches!(name, "Skill" | "skill_view") || (name == "call_tool" && matches!(arguments.get("name").and_then(Value::as_str), Some("Skill" | "skill_view")))
}

/// Pointer coordinate space declared for an ACP session's active model or route:
/// 1. The agent's live reported current model (`session.models().current`), when present.
/// 2. Else the route's configured model (`route_model`), when not `"default"`.
/// 3. Else the preset's declared `model_scope`, when it exclusively admits Gemini models.
pub(crate) fn computer_coordinate_space(session: &AgentSession, route_model: &str) -> mixdog_core_api::domain::computer::CoordinateSpace {
    coordinate_space_for(session.models().current.as_deref(), route_model, &session.preset.quirks.model_scope)
}

pub(super) fn coordinate_space_for(
    current_model: Option<&str>,
    route_model: &str,
    scope: &crate::preset::ModelScope,
) -> mixdog_core_api::domain::computer::CoordinateSpace {
    use mixdog_core_api::domain::computer::CoordinateSpace;
    if let Some(current) = current_model.filter(|model| !model.is_empty()) {
        return CoordinateSpace::for_model(current);
    }
    if !route_model.is_empty() && route_model != crate::agents::DEFAULT_MODEL {
        return CoordinateSpace::for_model(route_model);
    }
    match scope {
        crate::preset::ModelScope::OnlyPrefixes(prefixes)
            if !prefixes.is_empty() && prefixes.iter().all(|prefix| CoordinateSpace::for_model(prefix) == CoordinateSpace::Normalized1000) =>
        {
            CoordinateSpace::Normalized1000
        }
        _ => CoordinateSpace::FramePixels,
    }
}

/// A call the agent made of a Mixdog tool, run as a task of its own beside the turn's other work: the agent's other
/// calls, its reports and its questions are taken while it runs.
pub(super) struct Launch {
    pub(super) ask: ToolAsk,
    /// The call's id in the rows.
    pub(super) id: String,
    pub(super) handover: Handover,
    pub(super) calls: Arc<HandedCalls>,
    pub(super) session: Arc<AgentSession>,
    pub(super) coordinate_space: mixdog_core_api::domain::computer::CoordinateSpace,
    pub(super) attachments: Option<Arc<dyn crate::runs::Attachments>>,
    pub(super) cwd: String,
    /// The turn's stop: it ends the call where it is.
    pub(super) stop: CancellationToken,
    /// A message the user sends now takes the turn over: a generation goes on as a background task.
    pub(super) taken_over: CancellationToken,
    /// The turn ends without the call: it goes on as a background task.
    pub(super) release: CancellationToken,
    /// Takes the call's finished result back to the turn loop.
    pub(super) ended: tokio::sync::mpsc::UnboundedSender<LaunchedResult>,
    pub(super) fit: Arc<dyn mixdog_core_api::domain::ext::ToolImageFitter>,
    pub(super) compaction_guard: mixdog_agent::limits::CompactionGuard,
}

pub(super) fn image_output_for<'a>(session: &AgentSession, fit: &'a dyn mixdog_core_api::domain::ext::ToolImageFitter) -> crate::mcp::ImageOutput<'a> {
    crate::mcp::ImageOutput {
        supports_images: session.images,
        max_raw_bytes: session.preset.quirks.mcp_max_output_bytes,
        max_inline_text_bytes: session.preset.quirks.max_inline_text_bytes,
        fit,
    }
}

pub(crate) fn budget_tool_name<'a>(name: &'a str, arguments: &'a Value) -> &'a str {
    let bare = name.strip_prefix("mcp__plugin_mixdog_mixdog__").unwrap_or(name);
    if bare == "call_tool"
        && let Some(target) = arguments.get("name").and_then(Value::as_str).map(mixdog_js::js_trim).filter(|s| !s.is_empty())
    {
        return target.strip_prefix("mcp__plugin_mixdog_mixdog__").unwrap_or(target);
    }
    bare
}

pub(super) fn is_user_input_tool(name: &str, arguments: &Value) -> bool {
    matches!(budget_tool_name(name, arguments), "ask_user" | "handoff_user")
}

impl Launch {
    /// Runs the call until `due` where there is one, its tool's own hold ending by then, and hands the turn its result
    /// row and answer: its result; for a call not over by then, or one the turn ends without, the answer that it goes
    /// on as a background task, no longer the turn's; for one the session's loss or the turn's stop ended where it was
    /// (an approval it waits on included), that. A generation whose tool runs is handed on by its own loop, so that it is
    /// one task whoever asks first.
    pub(super) async fn run(self, due: Due) {
        let Self { ask, id, handover, calls, session, coordinate_space, attachments, cwd, stop, taken_over, release, ended, fit, compaction_guard } = self;
        let call = ToolCall { id: id.clone(), name: ask.name.clone(), arguments: ask.arguments.clone(), native_type: None };
        let held = calls.clone();
        let ignore_user_input_wake = !session.steering_supported();
        let generation = mixdog_agent::tools::generates_media(&ask.name, &ask.arguments).then(CallBackground::default);
        let going_on = generation.clone();
        let mut running: Running = Box::pin(async move { held.call_by_in_space(call, due.hold, coordinate_space, ignore_user_input_wake, going_on).await });
        let over = tokio::select! {
            biased;
            outcome = &mut running => Ok(outcome),
            () = session.gone().cancelled() => Err(Some("The agent's session ended before this call did.")),
            () = taken_over.cancelled(), if generation.is_some() => Err(None),
            () = stop.cancelled() => Err(Some("Cancelled")),
            () = until(due.answer) => Err(None),
            () = release.cancelled() => Err(None),
        };
        let over = match &generation {
            Some(going_on) if matches!(over, Err(None)) && !going_on.take() => {
                going_on.go_on(BackgroundAsk::WaitOver);
                Ok(running.as_mut().await)
            }
            // Its tool had not started when the user ended the turn: there is nothing to leave running.
            Some(_) if matches!(over, Err(None)) && (calls.stopped() || taken_over.is_cancelled()) => Err(Some("Cancelled")),
            _ => over,
        };
        let left_running = generation.as_ref().filter(|_| calls.stopped()).and_then(|going_on| going_on.task_id().map(str::to_owned));
        // The same call made again while its task runs is answered with that task; one that asked not to wait may be meant twice.
        if let Some(going_on) = &generation
            && let Some(task) = going_on.task_id()
            && going_on.ask() != Some(BackgroundAsk::AtOnce)
        {
            session.keep_call(ask.name.clone(), ask.arguments.clone(), task.to_owned());
        }
        let image_output = image_output_for(&session, fit.as_ref());
        let artifacts = calls.artifacts();
        let (row, skill_bodies, committed, answer, aborted) = match over {
            // The stop that cut the call's batch left its task running: without its answer the call would be made again.
            Ok(_) if let Some(task) = left_running => {
                let text = crate::mcp::kept(&ask.name, &task);
                (rows::tool_result_kept(new_item_id(), &id, text.clone(), &task), Vec::new(), None, crate::mcp::kept_answer(&text, &task), false)
            }
            Ok(outcome) => {
                if !outcome.failed
                    && mixdog_agent::limits::is_committed_file_edit(
                        &ask.name,
                        &ask.arguments,
                        outcome.message.ui_diff.as_deref(),
                        Some(&outcome.message.text()),
                    )
                {
                    compaction_guard.record_progress();
                }
                let skill_bodies = if is_skill_call(&ask.name, &ask.arguments) {
                    outcome.follow_ups.iter().filter(|text| text.trim_start().starts_with("<skill>")).cloned().collect()
                } else {
                    Vec::new()
                };
                let fallback = crate::runs::NoAttachments;
                let attachments: &dyn crate::runs::Attachments = attachments.as_deref().unwrap_or(&fallback);
                let budget_name = budget_tool_name(&ask.name, &ask.arguments);
                let answer = crate::mcp::rendered(&outcome, budget_name, image_output, attachments, artifacts.as_deref()).await;
                (rows::tool_message(new_item_id(), &outcome.message), skill_bodies, None, answer, false)
            }
            Err(Some(text)) => {
                drop(running);
                (rows::tool_result(new_item_id(), &id, text.to_owned(), true, None), Vec::new(), None, crate::mcp::result_text(text.to_owned(), true), true)
            }
            Err(None) => {
                calls.let_go(&id).await;
                let result_iid = new_item_id();
                let user_input = is_user_input_tool(&ask.name, &ask.arguments);
                let (committed_tx, pending) = if user_input {
                    let (tx, rx) = tokio::sync::oneshot::channel();
                    (Some(tx), Some((result_iid.clone(), rx)))
                } else {
                    (None, None)
                };
                let budget_name = budget_tool_name(&ask.name, &ask.arguments);
                let generation = generation.map(|going_on| (going_on, mixdog_agent::tools::generation_label(&ask.name, &ask.arguments)));
                let admission = match &generation {
                    Some((_, label)) => calls.kept_generation(&id, budget_name, label.as_deref()).await,
                    None => None,
                };
                let call = (calls, id.clone(), pending);
                let generation = generation.map(|(going_on, label)| (going_on, label, admission));
                let task = keep(&handover, &cwd, &ask.name, budget_name, call, generation, (image_output, fit.clone()), attachments, artifacts, running);
                session.keep_call(ask.name.clone(), ask.arguments.clone(), task.clone());
                let text = if user_input { crate::mcp::kept_user_input(budget_name, &task) } else { crate::mcp::kept(&ask.name, &task) };
                let row = if user_input {
                    rows::tool_result_pending(result_iid, &id, text.clone(), &task)
                } else {
                    rows::tool_result_kept(result_iid, &id, text.clone(), &task)
                };
                let answer = crate::mcp::kept_answer(&text, &task);
                let committed = committed_tx.map(|tx| (task, tx));
                (row, Vec::new(), committed, answer, false)
            }
        };
        let _ = ended.send(LaunchedResult { row, skill_bodies, committed, reply: Some(LaunchedAnswer { ask, answer, aborted }) });
    }
}

/// The provisional result row of a call gone on in the background, and the signal that it is stored.
pub(super) type PendingRow = (ItemId, tokio::sync::oneshot::Receiver<()>);

/// Lets `running`, a call of the Mixdog tool `tool` that the turn's `calls` let go of under its id, go on as a
/// background task of the session on its table of tool calls, which its `task` tool reads: the task ends with the call
/// and keeps its result whole, images included, its end is delivered to the session, and a cancel of the task stops
/// the call. However the call ends, what it still asks the person is closed. A `generation`'s tool has not started yet: it is
/// told its task and ends only with that task's cancel, the task is labelled as the loop labels one, and its admission, where
/// it has one, gives the task its id and its place in its turn's set. The task's id.
#[allow(clippy::too_many_arguments)]
pub(super) fn keep(
    handed: &Handover,
    cwd: &str,
    tool: &str,
    budget_tool: &str,
    (calls, id, pending): (Arc<HandedCalls>, String, Option<PendingRow>),
    generation: Option<(CallBackground, Option<String>, Option<mixdog_agent::tools::Admission>)>,
    (image_output, fit): (crate::mcp::ImageOutput<'_>, Arc<dyn mixdog_core_api::domain::ext::ToolImageFitter>),
    attachments: Option<Arc<dyn crate::runs::Attachments>>,
    artifacts: Option<Arc<dyn mixdog_agent::offload::ArtifactStore>>,
    running: Running,
) -> String {
    let (supports_images, max_raw_bytes, max_inline_text_bytes) =
        (image_output.supports_images, image_output.max_raw_bytes, image_output.max_inline_text_bytes);
    let call = mixdog_rt::spawn("acp.kept-call", TaskClass::Work, mixdog_rt::carry_task_locals(running));
    let stop = call.abort_handle();
    let render: Arc<dyn Fn(&Value) -> String + Send + Sync> = Arc::new(|result: &Value| result["content"].as_str().unwrap_or_default().to_owned());
    let tool_name = budget_tool.to_owned();
    let (going_on, label, admission) = match generation {
        Some((going_on, label, admission)) => (Some(going_on), label, admission),
        None => (None, None, None),
    };
    let generation_stop = going_on.as_ref().map(|going_on| going_on.stop().clone());
    let job = NewJob {
        task_id: admission.as_ref().map(|admission| admission.task_id().to_owned()),
        operation: if going_on.is_some() { budget_tool } else { tool }.to_owned(),
        label,
        owner: JobOwner { caller_session_id: Some(handed.thread.as_str().to_owned()), ..JobOwner::default() },
        cancel: Some(Arc::new(move || {
            if let Some(generation) = &generation_stop {
                generation.cancel();
            }
            stop.abort();
        })),
        block_task_cancel: pending.is_some(),
        cwd: Some(cwd.to_owned()),
        render: Some(render),
        ..NewJob::default()
    };
    let (told, board) = (going_on.clone(), handed.tools.tasks().clone());
    let started = handed.tools.tasks().start(job, move |task| async move {
        let ended = call.await;
        if told.is_some_and(|going_on| going_on.is_told()) {
            board.told(&task);
        }
        if let Some((result_iid, committed_rx)) = pending
            && committed_rx.await.is_ok()
        {
            let body = match &ended {
                Ok(ended) => rows::tool_message(result_iid.clone(), &ended.message).body,
                Err(_) => rows::tool_result(result_iid.clone(), &id, "Cancelled".to_owned(), true, None).body,
            };
            calls.settle_detached_result(&id, result_iid.as_str(), body).await;
        }
        calls.released(&id).await;
        let image_output = crate::mcp::ImageOutput { supports_images, max_raw_bytes, max_inline_text_bytes, fit: fit.as_ref() };
        let fallback = crate::runs::NoAttachments;
        let attachments: &dyn crate::runs::Attachments = attachments.as_deref().unwrap_or(&fallback);
        match ended {
            Ok(ended) if !ended.failed => {
                let kept = crate::mcp::kept_result(&ended, &tool_name, image_output, attachments, artifacts.as_deref()).await;
                let text_only = kept["images"].as_array().is_none_or(Vec::is_empty);
                Ok(Some(if text_only { TaskResult::Content(kept["content"].as_str().unwrap_or_default().to_owned()) } else { TaskResult::Json(kept) }))
            }
            Ok(ended) => Err(crate::mcp::text_of(&ended, &tool_name, image_output, attachments, artifacts.as_deref()).await),
            Err(_) => Err("The call was stopped before it ended.".to_owned()),
        }
    });
    let task = started.expect("the table gives a task that names no id a new one");
    if let Some(admission) = admission {
        admission.started(handed.tools.tasks());
    }
    if let Some(going_on) = going_on {
        going_on.handed_on(&task);
    }
    task
}

/// When a call of a Mixdog tool that reached the session's server at `received` is answered at the latest, for an agent
/// that gives such a call up after `deadline`: a tenth of the deadline before it, for the answer's way back. `None`
/// for an agent that waits until the call ends.
pub(super) fn answer_due(deadline: Option<Duration>, received: tokio::time::Instant) -> Option<tokio::time::Instant> {
    // The tenth covers the answer's way back: the call's row stored, the MCP reply sent and read by the agent's CLI.
    deadline.map(|deadline| received + deadline - deadline / 10)
}

/// When a tool that holds its answer for work to end (`shell`'s foreground wait, `task` wait) ends its hold, for such a
/// call: a fifth of the deadline before it, so the tool answers as it does at its own limit before [`answer_due`].
pub(super) fn hold_due(deadline: Option<Duration>, received: tokio::time::Instant) -> Option<std::time::Instant> {
    // The tenth beyond `answer_due`'s covers what follows the hold: the tool's own answer (its output read, a command moved
    // to the background) and the pipeline after it (hooks, the result's offload).
    deadline.map(|deadline| (received + deadline - deadline / 5).into_std())
}

/// When the call is answered at the latest ([`answer_due`]) and when the tool's own hold ends ([`hold_due`]).
#[derive(Clone, Copy, Default)]
pub(super) struct Due {
    pub(super) answer: Option<tokio::time::Instant>,
    pub(super) hold: Option<std::time::Instant>,
}

impl Due {
    pub(super) fn of(deadline: Option<Duration>, received: tokio::time::Instant) -> Self {
        Self { answer: answer_due(deadline, received), hold: hold_due(deadline, received) }
    }
}

pub(super) struct Call {
    /// The call's id in the turn's rows.
    pub(super) id: String,
    pub(super) tool: AgentTool,
    /// Its tool row is committed.
    pub(super) closed: bool,
    /// Its assistant card was opened as a `media` tool call.
    pub(super) opened_as_media: bool,
    /// Its committed edit has already been credited to the compaction guard.
    pub(super) edit_credited: bool,
}
