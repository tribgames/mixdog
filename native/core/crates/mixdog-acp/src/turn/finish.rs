//! The end of a turn: what it settles, what it reports of its usage, and how it ended.

use super::*;

/// Why the agent stopped short of an answer, by the stop reason it closed its prompt with; `None` for a turn it ended
/// itself.
pub fn cut_short(stop_reason: Option<&str>) -> Option<&'static str> {
    match stop_reason? {
        "refusal" => Some("it refused to go on"),
        "max_tokens" => Some("it reached its limit of output tokens"),
        "max_turn_requests" => Some("it reached its limit of model requests for one turn"),
        _ => None,
    }
}

/// What the turn reports of its tokens: the prompt answer's usage, and the agent's own report of its context
/// (`reported`). `None` for a turn that has neither. `(started_at_ms, request_ms, run_ms)`: when the turn started, how
/// long the agent had it (what its speed is read over), and how long the whole turn ran (what the ledger records it over).
pub(super) fn usage_of(
    answer: &Value,
    reported: Option<ContextUse>,
    cost: Option<UsdTicks>,
    context: &TurnContext,
    (started_at_ms, request_ms, run_ms): (i64, u64, u64),
    tool_calls: u64,
) -> Option<TurnUsage> {
    let usage = answer.get("usage").filter(|usage| usage.is_object());
    if usage.is_none() && reported.is_none() && cost.is_none() {
        return None;
    }
    let count = |key: &str| usage.and_then(|usage| usage.get(key)).and_then(Value::as_u64);
    Some(TurnUsage {
        input_tokens: count("inputTokens").unwrap_or(0),
        output_tokens: count("outputTokens").unwrap_or(0),
        cached_read_tokens: count("cachedReadTokens").unwrap_or(0),
        cached_write_tokens: count("cachedWriteTokens").unwrap_or(0),
        thought_tokens: count("thoughtTokens"),
        total_tokens: count("totalTokens"),
        context: reported,
        model: context.model.clone(),
        tool_calls,
        started_at_ms,
        request_ms,
        run_ms,
        cost,
    })
}

/// A turn's timing at its end `now_ms`, the agent having had it for `request_ms`: `(started_at_ms, request_ms, run_ms)` of
/// [`usage_of`].
pub(super) fn timing_of(started_at_ms: i64, request_ms: u64, now_ms: i64) -> (i64, u64, u64) {
    (started_at_ms, request_ms, (now_ms - started_at_ms).max(0) as u64)
}

/// The protocol's answer to a request about a resource the agent does not hold (`RESOURCE_NOT_FOUND`): the code a
/// turn whose agent lost its session fails with, and the one an agent answers a prompt of a session it lost with.
pub(crate) const SESSION_NOT_FOUND: i64 = -32002;

/// Whether the error's structured `data` names a context overflow by code.
pub(super) fn structured_context_overflow_data(data: &Value) -> bool {
    const OVERFLOW_CODES: &[&str] = &[
        "context_length_exceeded",
        "context_window_exceeded",
        "model_context_window_exceeded",
        "prompt_too_long",
        "input_too_long",
        "token_limit_exceeded",
        "max_input_tokens_exceeded",
        "max_total_tokens_exceeded",
    ];
    let matches_code = |value: &Value| {
        value.as_str().is_some_and(|raw| {
            let norm = raw.trim().to_ascii_lowercase();
            OVERFLOW_CODES.iter().any(|code| norm == *code)
        })
    };
    let check_obj = |obj: &serde_json::Map<String, Value>| ["code", "type", "reason", "status"].iter().any(|key| obj.get(*key).is_some_and(matches_code));
    match data {
        Value::Object(obj) => check_obj(obj) || obj.get("error").and_then(Value::as_object).is_some_and(check_obj),
        _ => false,
    }
}

pub(super) fn is_context_overflow_error(message: &str, data: Option<&Value>, detail: Option<&str>) -> bool {
    if data.is_some_and(structured_context_overflow_data) {
        return true;
    }
    // Antigravity (`agy_acp_server`) defines no JSON-RPC error code or structured `data` field for context overflow
    // (`acp.exceptions.RequestError` exposes only the standard JSON-RPC/ACP codes and `api_errors.format_execution_error`
    // flattens `google.rpc.Status` into plain text), so classify the text when no structured code is present.
    use mixdog_core_api::domain::provider::ErrorKind;
    let combined = match detail {
        Some(detail) if !detail.is_empty() && !message.contains(detail) => std::borrow::Cow::Owned(format!("{message}: {detail}")),
        _ => std::borrow::Cow::Borrowed(message),
    };
    mixdog_ai::retry::classify::wording_kind(ErrorKind::Unknown, &combined) == ErrorKind::ContextOverflow
}

/// The turn failed with what the agent said, `message`, any structured `data`, and the error code it answered with, if
/// any. A failure that says the sign-in no longer holds is the protocol's `AUTH_REQUIRED`, and one that says the
/// agent's session is gone is [`SESSION_NOT_FOUND`], whatever code the agent gave it.
pub(super) fn failure(quirks: &crate::preset::Quirks, message: String, data: Option<String>, code: Option<i64>) -> TurnEnd {
    let says = |markers: &[String]| {
        markers.iter().any(|marker| message.contains(marker.as_str()) || data.as_deref().is_some_and(|detail| detail.contains(marker.as_str())))
    };
    let code = if says(&quirks.signed_out_failures) {
        Some(crate::agents::AUTH_REQUIRED)
    } else if says(&quirks.lost_session_failures) {
        Some(SESSION_NOT_FOUND)
    } else {
        code
    };
    let message = match data {
        Some(detail) if !detail.is_empty() && !message.contains(&detail) => format!("{message}: {detail}"),
        _ => message,
    };
    TurnEnd::Failed { message, code, reported: true, notice: None }
}

pub(super) async fn finish_turn(
    reply: &mut Reply<'_>,
    ended: Ended,
    prompt: Option<u64>,
    stream: tokio::sync::mpsc::UnboundedReceiver<Incoming>,
    launched_rows: &mut tokio::sync::mpsc::UnboundedReceiver<LaunchedResult>,
    started_at_ms: i64,
    answered_at: i64,
) -> TurnEnd {
    let session = reply.session;
    let context = reply.context;
    let surface = reply.surface.clone();
    let stop = &reply.stop.clone();
    let tally = Tally {
        started_at_ms,
        answered_at,
        reported: reply.seen_context.map(|(_, context)| context),
        tool_calls: reply.order.len() as u64 + reply.late + reply.handed,
    };
    let tool_calls = tally.tool_calls;
    let cancelled_by_agent = matches!(&ended, Ended::Agent(Some(Ok(answer))) if answer.get("stopReason").and_then(Value::as_str) == Some("cancelled"));
    match ended {
        Ended::Agent(Some(Err(error))) => {
            reply.launches_ended(surface.as_ref(), stop, launched_rows).await;
            reply.report_tool_exclusions().await;
            let _ = reply.show_held().await;
            let saved = reply.close(surface.as_ref(), (INTERRUPTED_CALL, true), TextClose::Plain).await.is_ok();
            session.detach(stream, Vec::new()).await;
            tally.report_usage(reply, &Value::Null).await;
            let detail = error.data_text();
            // The handoff is written from the stored rows: one that could not be stored is not rolled over.
            if saved && !reply.replying && is_context_overflow_error(&error.message, Some(&error.data), detail.as_deref()) {
                let message = match detail {
                    Some(detail) if !detail.is_empty() && !error.message.contains(&detail) => format!("{}: {detail}", error.message),
                    _ => error.message,
                };
                return TurnEnd::ContextOverflow {
                    message,
                    used: reply.occupancy.unwrap_or(0),
                    effective_window: reply.effective_context_window(),
                    tool_calls,
                };
            }
            failure(&session.preset.quirks, error.message, detail, Some(error.code))
        }
        Ended::Agent(answer) if !cancelled_by_agent => finish_answered(reply, answer, &tally, stream, launched_rows).await,
        Ended::SendNow(qid, answer) => {
            let answer = answer.unwrap_or(Value::Null);
            reply.launches_ended(surface.as_ref(), stop, launched_rows).await;
            let _ = reply.show_held().await;
            let close_err = reply.close(surface.as_ref(), ("Cancelled", true), TextClose::FinalOrDefer).await.err();
            session.detach(stream, Vec::new()).await;
            tally.report_usage(reply, &answer).await;
            match close_err {
                Some(RunError::Cancelled) => TurnEnd::Interrupted,
                Some(err) => crate::runs::save_failed_end("The turn's reply", &err),
                None => {
                    if let Some(slot) = &context.send_now {
                        *slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(qid);
                    }
                    TurnEnd::Completed { text: std::mem::take(&mut reply.last_text), stop_reason: Some("cancelled".to_owned()), tool_calls }
                }
            }
        }
        Ended::Compact(due, effective_window, answer) => finish_rollover(reply, Some((due, effective_window)), answer, &tally, stream, launched_rows).await,
        Ended::CompactionWithdrawn(answer) => finish_rollover(reply, None, answer, &tally, stream, launched_rows).await,
        Ended::Gone => {
            reply.launches_ended(surface.as_ref(), stop, launched_rows).await;
            let _ = reply.show_held().await;
            let _ = reply.close(surface.as_ref(), ("The agent's process ended before this call did.", true), TextClose::Plain).await;
            session.detach(stream, Vec::new()).await;
            let closed = session.closed().to_string();
            TurnEnd::Failed {
                message: closed.clone(),
                code: None,
                reported: false,
                notice: Some(mixdog_agent::env::NoticePayload::new("acp-session-closed").param("agent", session.preset.label.as_str()).detail(closed)),
            }
        }
        ended @ (Ended::Agent(_) | Ended::Stopped | Ended::Surface(_)) => {
            // An agent-initiated cancellation may carry usage and needs no second cancel.
            let answer = match &ended {
                Ended::Agent(Some(Ok(answer))) => answer,
                _ => {
                    session.cancel(prompt);
                    &Value::Null
                }
            };
            let closing = surface.closing();
            reply.launches_ended(closing.as_ref(), stop, launched_rows).await;
            reply.surface = closing.clone();
            let _ = reply.show_held().await;
            let _ = reply.close(closing.as_ref(), ("Cancelled", true), TextClose::Plain).await;
            session.detach(stream, Vec::new()).await;
            tally.report_usage(reply, answer).await;
            match ended {
                Ended::Surface(err) if !matches!(err, RunError::Cancelled) => crate::runs::save_failed_end("The turn's reply", &err),
                _ => TurnEnd::Interrupted,
            }
        }
    }
}

/// What the turn's usage report counts, fixed once the agent's answer arrived.
pub(super) struct Tally {
    pub(super) started_at_ms: i64,
    pub(super) answered_at: i64,
    /// The agent's own report of its context that the turn told.
    pub(super) reported: Option<ContextUse>,
    pub(super) tool_calls: u64,
}

impl Tally {
    pub(super) async fn report_usage(&self, reply: &Reply<'_>, answer: &Value) {
        let context = reply.context;
        let timing = timing_of(self.started_at_ms, reply.model_time.worked_ms(self.answered_at), (context.now_ms)());
        if let Some(usage) = usage_of(answer, self.reported, reply.cost, context, timing, self.tool_calls) {
            let _ = reply.surface.usage(usage).await;
        }
    }
}

/// The end of a turn whose prompt the agent closed itself (not as cancelled): its answer, a refusal, a notice of a failure
/// of its own, or a stop before the reply ended.
pub(super) async fn finish_answered(
    reply: &mut Reply<'_>,
    answer: Option<Result<Value, RpcError>>,
    tally: &Tally,
    stream: tokio::sync::mpsc::UnboundedReceiver<Incoming>,
    launched_rows: &mut tokio::sync::mpsc::UnboundedReceiver<LaunchedResult>,
) -> TurnEnd {
    let session = reply.session;
    let context = reply.context;
    let surface = reply.surface.clone();
    let stop = &reply.stop.clone();
    let tool_calls = tally.tool_calls;
    let answer = answer.and_then(Result::ok);
    // A held trailing chunk is a failure notice when it closes a usage-less prompt (`failure_mark`) or matches
    // the agent's verbatim in-band quota-exhausted notice (`quota_notice_prefix`); anything else is reply text.
    let quirks = &session.preset.quirks;
    let notice = match notice::end(&mut reply.held, quirks, answer.as_ref(), reply.saw_live_usage) {
        Some(notice::HeldEnd::Notice(said)) => Some(said),
        Some(notice::HeldEnd::Reply(text)) => {
            let _ = reply.text(&text).await;
            None
        }
        None => None,
    };
    let stop_reason = answer.as_ref().and_then(|answer| answer.get("stopReason").and_then(Value::as_str)).map(str::to_owned);
    let short = cut_short(stop_reason.as_deref());
    reply.report_tool_exclusions().await;
    let refuses = |said: &str| {
        let said = said.to_lowercase();
        quirks.account_refusals.iter().any(|refusal| said.contains(&refusal.to_lowercase()))
    };
    let refused_by_text = notice.is_none() && tool_calls == 0 && refuses(&reply.said);
    // A call still open when the agent closes its turn normally is work it keeps running in its own process;
    // on a refusal, token/request limit, or failure notice, open calls are closed with why it stopped.
    // A notice decides the turn whatever stop reason closed it: the agent's own quota notice ends the turn as a
    // failure even when the agent reported the stop as a refusal.
    let (background, close_err) = if let Some(notice_text) = notice.as_deref() {
        reply.launches_ended(surface.as_ref(), stop, launched_rows).await;
        let mode = if refuses(notice_text) { TextClose::Refusal } else { TextClose::Plain };
        let close_err = reply.close(surface.as_ref(), (INTERRUPTED_CALL, true), mode).await.err();
        (Vec::new(), close_err)
    } else if let Some(why) = short {
        reply.launches_ended(surface.as_ref(), stop, launched_rows).await;
        let text = format!("{} stopped before this call ended ({why}).", session.preset.label);
        let mode = if stop_reason.as_deref() == Some("refusal") { TextClose::Refusal } else { TextClose::Plain };
        // The "stopped early" notice follows the reply below, so this reply is committed unmarked.
        let close_err = reply.close(surface.as_ref(), (&text, true), mode).await.err();
        (Vec::new(), close_err)
    } else {
        reply.launches_ended(surface.as_ref(), &reply.release.clone(), launched_rows).await;
        let mode = if refused_by_text { TextClose::Refusal } else { TextClose::FinalOrDefer };
        match reply.close(surface.as_ref(), ("Still running in the agent's background.", false), mode).await {
            Ok(background) => (background, None),
            Err(err) => (Vec::new(), Some(err)),
        }
    };
    session.detach(stream, background).await;
    let answer = answer.unwrap_or(Value::Null);
    tally.report_usage(reply, &answer).await;
    // A reply, or a notice, that is the agent's word that the account may not use it is no answer to the
    // prompt: the turn is refused, in the agent's own words. A notice of another failure fails the turn.
    match (notice, close_err) {
        (Some(notice), _) if refuses(&notice) => TurnEnd::Refused { message: notice },
        // The handoff is written from the stored rows: one that could not be stored is not rolled over.
        (Some(notice), None) if !reply.replying && is_context_overflow_error(&notice, None, None) => {
            TurnEnd::ContextOverflow { message: notice, used: reply.occupancy.unwrap_or(0), effective_window: reply.effective_context_window(), tool_calls }
        }
        (Some(notice), _) => failure(quirks, notice, None, None),
        (None, Some(RunError::Cancelled)) => TurnEnd::Interrupted,
        (None, Some(err)) => crate::runs::save_failed_end("The turn's final reply", &err),
        (None, None) if refused_by_text => TurnEnd::Refused { message: reply.said.trim().to_owned() },
        (None, None) => {
            let recovered_by_outer = context.defer_cut_short_notice && matches!(stop_reason.as_deref(), Some("max_tokens" | "refusal"));
            if let Some(why) = short
                && !recovered_by_outer
            {
                let payload = mixdog_agent::env::NoticePayload::new("acp-stopped-early")
                    .param("agent", session.preset.label.as_str())
                    .param("reason", stop_reason.as_deref().unwrap_or_default());
                let _ = surface.coded_notice(format!("{} stopped early: {why}.", session.preset.label), true, payload).await;
            }
            TurnEnd::Completed { text: std::mem::take(&mut reply.last_text), stop_reason, tool_calls }
        }
    }
}

/// The end of a turn cancelled for a mid-turn rollover: `compact` (when due, in what window) for one still due, `None` for
/// one a later reading withdrew; `answer` is the agent's answer to the cancel.
pub(super) async fn finish_rollover(
    reply: &mut Reply<'_>,
    compact: Option<(crate::runs::Due, u64)>,
    answer: Value,
    tally: &Tally,
    stream: tokio::sync::mpsc::UnboundedReceiver<Incoming>,
    launched_rows: &mut tokio::sync::mpsc::UnboundedReceiver<LaunchedResult>,
) -> TurnEnd {
    let session = reply.session;
    let context = reply.context;
    let surface = reply.surface.clone();
    let tool_calls = tally.tool_calls;
    // A quiet rollover can still owe a plan result. Finish it through the normal cancellation-safe path.
    reply.join_launches().await;
    let mut close_err = None;
    while let Ok(row) = launched_rows.try_recv() {
        close_err = close_err.or(Box::pin(reply.launch_ended(row)).await.err());
    }
    if reply.running != 0 {
        close_err.get_or_insert(RunError::NotApplied);
    }
    close_err = close_err.or(reply.show_held().await.err());
    close_err = close_err.or(reply.close(surface.as_ref(), ("Cancelled", true), TextClose::Plain).await.err());
    session.detach(stream, Vec::new()).await;
    tally.report_usage(reply, &answer).await;
    if context.cancel.is_cancelled() {
        close_err.get_or_insert(RunError::Cancelled);
    }
    // The handoff is written from the stored rows: one that could not be stored is not rolled over, and the
    // session cancelled for it is left behind.
    if close_err.is_some()
        && let Some(compaction) = &context.mid_turn_compaction
    {
        compaction.left_behind.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    match (close_err, compact) {
        (Some(RunError::Cancelled), _) => TurnEnd::Interrupted,
        (Some(err), _) => crate::runs::save_failed_end("The turn's reply", &err),
        (None, Some((due, effective_window))) => {
            TurnEnd::CompactNeeded { due, effective_window, tool_calls, withheld_tool_results: std::mem::take(&mut reply.withheld_tool_results) }
        }
        (None, None) => TurnEnd::CompactionWithdrawn { tool_calls, withheld_tool_results: std::mem::take(&mut reply.withheld_tool_results) },
    }
}
