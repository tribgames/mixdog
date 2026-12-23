//! The tool-call cards an exchange shows while a response streams: a provisional card per started call, the id it
//! takes once the call completes, and the reconciliation with the calls the response returns.

use crate::repair::ToolCallIds;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct InFlightToolStart {
    raw_id: String,
    renamed_raw_id: Option<String>,
    resolved_id: String,
    name: String,
    compat_synthesized: bool,
    raw_args: String,
    /// What the call's row shows of its arguments while they stream; none for a tool with no known subject.
    preview: Option<crate::tool_args_preview::ArgsPreview>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct ObservedToolCard {
    pub(super) resolved_id: String,
    pub(super) name: String,
    pub(super) arguments: serde_json::Value,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct ObservedToolDone {
    pub(super) call: mixdog_core_api::domain::provider::ToolCall,
    pub(super) replaces: Option<String>,
}

/// The provisional id a resolved card takes over, when it had one and the resolved call carries another.
fn replaced(provisional_id: String, id: &str) -> Option<String> {
    (provisional_id != id && !provisional_id.is_empty()).then_some(provisional_id)
}

fn is_leaked_tool_call_id(id: &str) -> bool {
    id.contains("_leaked_")
}

fn is_compat_synthesized_id(id: &str) -> bool {
    id.strip_prefix("call_").is_some_and(|hex| hex.len() == 16 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
}

fn parse_in_flight_args(raw: &str) -> Option<serde_json::Value> {
    if raw.is_empty() {
        return Some(serde_json::json!({}));
    }
    mixdog_js::json_parse(raw).ok().or_else(|| serde_json::from_str(raw).ok())
}

fn in_flight_args_match(raw_args: &str, done_args: &serde_json::Value) -> bool {
    if let Some(parsed) = parse_in_flight_args(raw_args) {
        return &parsed == done_args;
    }
    done_args.get("__invalidToolArgs").and_then(serde_json::Value::as_bool) == Some(true)
        && done_args.get("__rawArguments").and_then(serde_json::Value::as_str) == Some(raw_args)
}

/// Records an explicit compat indexed call rename (`from -> to`) against the exact in-flight start.
pub(super) fn record_in_flight_id_rename(in_flight: &mut [InFlightToolStart], from: &str, to: &str) {
    if from.is_empty() || to.is_empty() {
        return;
    }
    if let Some(entry) = in_flight.iter_mut().find(|entry| entry.raw_id == from || entry.renamed_raw_id.as_deref() == Some(from)) {
        entry.renamed_raw_id = Some(to.to_owned());
    }
}

/// Tracks streamed argument fragments against their exact in-flight start id without heuristic guessing; the id of the
/// provisional call the fragment belongs to, as its start was observed, with the preview of its arguments when the
/// fragment changed it. A preview that can no longer change reads no fragment.
pub(super) fn record_in_flight_args_delta(in_flight: &mut [InFlightToolStart], id: &str, delta: &str) -> Option<(String, serde_json::Value)> {
    if id.is_empty() {
        return None;
    }
    let entry = in_flight.iter_mut().find(|entry| entry.raw_id == id || entry.renamed_raw_id.as_deref() == Some(id))?;
    entry.raw_args.push_str(delta);
    let preview = entry.preview.as_mut().filter(|preview| !preview.settled())?.feed(delta)?;
    Some((entry.resolved_id.clone(), preview))
}

/// Builds a provisional `ToolCall` for `StreamEvent::ToolCallStart`,
/// deduplicating repeated in-flight starts BEFORE allocating an id so `provisional_ids` never
/// drifts ahead of `ResponseBuilder`'s `ToolCallIds`.
pub(super) fn provisional_tool_call(
    ids: &mut ToolCallIds,
    in_flight: &mut Vec<InFlightToolStart>,
    id: &str,
    name: &str,
) -> Option<mixdog_core_api::domain::provider::ToolCall> {
    if id.is_empty() || name.is_empty() || in_flight.iter().any(|entry| entry.raw_id == id) {
        return None;
    }
    let mut provisional =
        mixdog_core_api::domain::provider::ToolCall { id: id.to_owned(), name: name.to_owned(), arguments: serde_json::Value::Null, native_type: None };
    ids.resolve(&mut provisional);
    if provisional.id.is_empty() {
        return None;
    }
    in_flight.push(InFlightToolStart {
        raw_id: id.to_owned(),
        renamed_raw_id: None,
        resolved_id: provisional.id.clone(),
        name: name.to_owned(),
        compat_synthesized: is_compat_synthesized_id(id),
        raw_args: String::new(),
        preview: crate::tool_args_preview::ArgsPreview::new(name),
    });
    Some(provisional)
}

/// Keeps `provisional_ids` aligned with `ResponseBuilder`'s `ToolCallIds` when `ToolCallDone`
/// arrives, handling both compat synthesized-ID renames and text-recovered (`_leaked_`) calls
/// that deduplicate an in-flight native call without hijacking unrelated native starts.
pub(super) fn sync_provisional_ids_on_done(
    ids: &mut ToolCallIds,
    in_flight: &mut Vec<InFlightToolStart>,
    raw_id: &str,
    resolved_done: &mixdog_core_api::domain::provider::ToolCall,
) -> ObservedToolDone {
    if !raw_id.is_empty()
        && let Some(pos) = in_flight.iter().position(|entry| entry.raw_id == raw_id)
    {
        let matched = in_flight.remove(pos);
        return ObservedToolDone { call: resolved_done.clone(), replaces: replaced(matched.resolved_id, &resolved_done.id) };
    }
    let mut dummy =
        mixdog_core_api::domain::provider::ToolCall { id: raw_id.to_owned(), name: String::new(), arguments: serde_json::Value::Null, native_type: None };
    ids.resolve(&mut dummy);

    if !raw_id.is_empty()
        && let Some(pos) = in_flight.iter().position(|entry| entry.renamed_raw_id.as_deref() == Some(raw_id))
    {
        let matched = in_flight.remove(pos);
        return ObservedToolDone { call: resolved_done.clone(), replaces: replaced(matched.resolved_id, &resolved_done.id) };
    }

    if is_leaked_tool_call_id(raw_id) {
        if let Some(pos) =
            in_flight.iter().position(|entry| entry.name == resolved_done.name && in_flight_args_match(&entry.raw_args, &resolved_done.arguments))
        {
            let matched = in_flight.remove(pos);
            let mut call = resolved_done.clone();
            call.id = matched.resolved_id;
            return ObservedToolDone { call, replaces: None };
        }
        return ObservedToolDone { call: resolved_done.clone(), replaces: None };
    }

    if !resolved_done.name.is_empty() {
        let pos = in_flight
            .iter()
            .position(|entry| {
                entry.compat_synthesized
                    && entry.renamed_raw_id.is_none()
                    && entry.name == resolved_done.name
                    && in_flight_args_match(&entry.raw_args, &resolved_done.arguments)
            })
            .or_else(|| {
                in_flight.iter().position(|entry| {
                    entry.compat_synthesized && entry.renamed_raw_id.is_none() && entry.raw_args.is_empty() && entry.name == resolved_done.name
                })
            });
        if let Some(pos) = pos {
            return ObservedToolDone { call: resolved_done.clone(), replaces: replaced(in_flight.remove(pos).resolved_id, &resolved_done.id) };
        }
    }
    ObservedToolDone { call: resolved_done.clone(), replaces: None }
}

/// Reconciles provisional starts and already-observed leaked/synthesized cards against the final
/// `StreamEvent::ReturnedCalls` list so compat ID-only renames and Cursor leaked-before-native
/// duplicates collapse onto a single card matching the committed native call id.
pub(super) fn reconcile_returned_calls(
    in_flight: &mut Vec<InFlightToolStart>,
    observed_cards: &mut Vec<ObservedToolCard>,
    observed_done_ids: &mut std::collections::HashSet<String>,
    final_calls: &[mixdog_core_api::domain::provider::ToolCall],
) -> Vec<ObservedToolDone> {
    let final_ids: std::collections::HashSet<&str> = final_calls.iter().map(|call| call.id.as_str()).collect();
    let mut out = Vec::new();
    for call in final_calls {
        if call.id.is_empty() || observed_done_ids.contains(&call.id) {
            continue;
        }
        if let Some(pos) = in_flight
            .iter()
            .position(|entry| entry.resolved_id == call.id || entry.raw_id == call.id || entry.renamed_raw_id.as_deref() == Some(call.id.as_str()))
            .or_else(|| {
                in_flight.iter().position(|entry| {
                    entry.compat_synthesized
                        && entry.renamed_raw_id.is_none()
                        && entry.name == call.name
                        && in_flight_args_match(&entry.raw_args, &call.arguments)
                })
            })
            .or_else(|| {
                in_flight
                    .iter()
                    .position(|entry| entry.compat_synthesized && entry.renamed_raw_id.is_none() && entry.raw_args.is_empty() && entry.name == call.name)
            })
        {
            let replaces = replaced(in_flight.remove(pos).resolved_id, &call.id);
            observed_done_ids.insert(call.id.clone());
            out.push(ObservedToolDone { call: call.clone(), replaces });
            continue;
        }
        if let Some(pos) =
            observed_cards.iter().position(|card| !final_ids.contains(card.resolved_id.as_str()) && card.name == call.name && card.arguments == call.arguments)
        {
            let replaces = replaced(observed_cards.remove(pos).resolved_id, &call.id);
            observed_done_ids.insert(call.id.clone());
            out.push(ObservedToolDone { call: call.clone(), replaces });
        }
    }
    out
}

#[cfg(test)]
mod provisional_tool_call_tests {
    use std::collections::HashSet;
    use std::collections::VecDeque;
    use std::sync::Arc;
    use std::sync::Mutex;
    use std::sync::atomic::AtomicU64;
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    use async_trait::async_trait;
    use mixdog_ai::providers::compat::chat::ChatDecoder;
    use mixdog_ai::providers::compat::profile::CompatProfile;
    use mixdog_ai::providers::compat::profile::CredentialKind;
    use mixdog_core_api::domain::keepalive::KeepaliveSchedule;
    use mixdog_core_api::domain::mock::MockApprovalGate;
    use mixdog_core_api::domain::mock::MockCodec;
    use mixdog_core_api::domain::mock::MockFileService;
    use mixdog_core_api::domain::mock::MockProcessManager;
    use mixdog_core_api::domain::mock::MockProgress;
    use mixdog_core_api::domain::provider::ModelRequest;
    use mixdog_core_api::domain::provider::ModelStream;
    use mixdog_core_api::domain::provider::ProviderAdapter;
    use mixdog_core_api::domain::provider::ProviderError;
    use mixdog_core_api::domain::provider::StopReason;
    use mixdog_core_api::domain::provider::StreamEvent;
    use mixdog_core_api::domain::provider::ToolCall;
    use mixdog_core_api::domain::provider::WireCodec;
    use mixdog_core_api::domain::provider::WireDecoder;
    use mixdog_core_api::domain::retry::RetryPolicy;
    use mixdog_core_api::domain::tool::SurfaceKind;
    use mixdog_core_api::domain::tool::ToolIo;
    use mixdog_protocol::ProviderId;
    use mixdog_protocol::ThreadId;
    use mixdog_protocol::TurnId;
    use serde_json::json;
    use tokio_util::sync::CancellationToken;

    use super::*;
    use crate::Run;
    use crate::RunCarry;
    use crate::RunConfig;
    use crate::env::AllowAll;
    use crate::env::Clock;
    use crate::env::CommitError;
    use crate::env::DrainRequest;
    use crate::env::JitterSource;
    use crate::env::NoGuards;
    use crate::env::Retracted;
    use crate::env::RetryWait;
    use crate::env::Rewrite;
    use crate::env::RunEnv;
    use crate::env::RunEvent;
    use crate::env::RunObserver;
    use crate::env::SteerEntry;
    use crate::env::SteerSource;
    use crate::env::TextRetraction;
    use crate::env::Ticket;
    use crate::env::TranscriptSink;
    use crate::message::AgentMessage;
    use crate::response::ResponseBuilder;
    use crate::tools::ToolEnv;
    use crate::tools::ToolSet;

    #[test]
    fn provisional_start_matches_builder_resolved_id_and_skips_empty_or_duplicate() {
        let existing = vec![AgentMessage::assistant("", vec![ToolCall { id: "call_0".into(), name: "read".into(), arguments: json!({}), native_type: None }])];
        let mut provisional_ids = ToolCallIds::new(&existing).in_session(1);
        let mut builder = ResponseBuilder::new("m", ToolCallIds::new(&existing).in_session(1));
        let mut in_flight = Vec::new();

        assert!(provisional_tool_call(&mut provisional_ids, &mut in_flight, "", "read").is_none());
        assert!(provisional_tool_call(&mut provisional_ids, &mut in_flight, "call_0", "").is_none());

        let first = provisional_tool_call(&mut provisional_ids, &mut in_flight, "call_0", "read").expect("provisional call");
        assert!(first.arguments.is_null());
        assert_eq!(first.name, "read");

        // Duplicate start on the SAME provisional_ids MUST be suppressed without allocating/drifting ids.
        assert!(
            provisional_tool_call(&mut provisional_ids, &mut in_flight, "call_0", "read").is_none(),
            "duplicate in-flight start must be suppressed before resolving an id"
        );

        builder.push(StreamEvent::ToolCallDone(ToolCall {
            id: "call_0".into(),
            name: "read".into(),
            arguments: json!({ "file_path": "a.rs" }),
            native_type: None,
        }));
        let done = builder.so_far().tool_calls.last().expect("done call").clone();
        let observed = sync_provisional_ids_on_done(&mut provisional_ids, &mut in_flight, "call_0", &done);
        assert_eq!(observed.replaces, None);
        assert_eq!(first.id, observed.call.id, "provisional id matches ToolCallDone resolved id even after collision/epoch");
        assert_eq!(observed.call.arguments, json!({ "file_path": "a.rs" }));

        // A second distinct call reusing the same raw provider id after ToolCallDone must stay aligned.
        let second = provisional_tool_call(&mut provisional_ids, &mut in_flight, "call_0", "edit").expect("second provisional");
        assert_ne!(second.id, first.id);
        builder.push(StreamEvent::ToolCallDone(ToolCall {
            id: "call_0".into(),
            name: "edit".into(),
            arguments: json!({ "file_path": "b.rs" }),
            native_type: None,
        }));
        let done_second = builder.so_far().tool_calls.last().expect("second done call").clone();
        let observed_second = sync_provisional_ids_on_done(&mut provisional_ids, &mut in_flight, "call_0", &done_second);
        assert_eq!(observed_second.replaces, None);
        assert_eq!(second.id, observed_second.call.id, "reused raw id after completion stays aligned with ResponseBuilder");

        // Compat-style unmatched ToolCallDone (synthesized 16-hex start id replaced by real provider id) returns alias and syncs resolver.
        let compat_start = provisional_tool_call(&mut provisional_ids, &mut in_flight, "call_0123456789abcdef", "grep").expect("compat start");
        builder.push(StreamEvent::ToolCallDone(ToolCall {
            id: "call_real".into(),
            name: "grep".into(),
            arguments: json!({ "pattern": "foo" }),
            native_type: None,
        }));
        let done_compat = builder.so_far().tool_calls.last().expect("compat done call").clone();
        let observed_compat = sync_provisional_ids_on_done(&mut provisional_ids, &mut in_flight, "call_real", &done_compat);
        assert_eq!(observed_compat.replaces.as_deref(), Some(compat_start.id.as_str()), "compat rename must carry replaced provisional id");
        assert!(in_flight.is_empty(), "consumed synthesized start must not remain orphaned in flight");

        let next_real = provisional_tool_call(&mut provisional_ids, &mut in_flight, "call_real", "read").expect("next real start");
        builder.push(StreamEvent::ToolCallDone(ToolCall {
            id: "call_real".into(),
            name: "read".into(),
            arguments: json!({ "file_path": "c.rs" }),
            native_type: None,
        }));
        let done_next_real = builder.so_far().tool_calls.last().expect("next real done").clone();
        let observed_next = sync_provisional_ids_on_done(&mut provisional_ids, &mut in_flight, "call_real", &done_next_real);
        assert_eq!(observed_next.replaces, None);
        assert_eq!(next_real.id, observed_next.call.id, "subsequent call after compat rename stays in lockstep");
    }

    #[test]
    fn provisional_tool_compat_indexed_rename_carries_alias_without_orphan() {
        let profile = CompatProfile::plain("gateway", "https://gateway.invalid/v1", CredentialKind::StaticKey { reauth_on_401: false });
        let mut decoder = ChatDecoder::new(profile, ProviderId::from("gateway"));
        let wire = [
            format!(
                "data: {}\n\n",
                json!({
                    "choices": [{
                        "delta": {
                            "tool_calls": [{
                                "index": 0,
                                "type": "function",
                                "function": { "name": "grep", "arguments": "{\"pat" }
                            }]
                        },
                        "finish_reason": null
                    }]
                })
            ),
            format!(
                "data: {}\n\n",
                json!({
                    "choices": [{
                        "delta": {
                            "tool_calls": [{
                                "index": 0,
                                "id": "call_real_0",
                                "function": { "arguments": "tern\":\"foo\"}" }
                            }]
                        },
                        "finish_reason": null
                    }]
                })
            ),
            format!("data: {}\n\n", json!({ "choices": [{ "delta": {}, "finish_reason": "tool_calls" }] })),
            "data: [DONE]\n\n".to_owned(),
        ];

        let mut events = Vec::new();
        for chunk in &wire {
            events.extend(decoder.feed(chunk.as_bytes()).expect("decode compat chunk"));
        }
        events.extend(decoder.finish().expect("decode compat finish"));

        let mut provisional_ids = ToolCallIds::new(&[]).in_session(0);
        let mut builder = ResponseBuilder::new("m", ToolCallIds::new(&[]).in_session(0));
        let mut in_flight = Vec::new();
        let mut observed = Vec::new();

        for event in events {
            match &event {
                StreamEvent::ToolCallStart { id, name } => {
                    if let Some(provisional) = provisional_tool_call(&mut provisional_ids, &mut in_flight, id, name) {
                        observed.push((provisional, true, None));
                    }
                }
                StreamEvent::ToolCallArgsDelta { id, delta } => {
                    record_in_flight_args_delta(&mut in_flight, id, delta);
                }
                _ => {}
            }
            let raw_done_id = match &event {
                StreamEvent::ToolCallDone(call) => Some(call.id.clone()),
                _ => None,
            };
            builder.push(event);
            if let Some(raw_id) = raw_done_id
                && let Some(call) = builder.so_far().tool_calls.last().cloned()
            {
                let done = sync_provisional_ids_on_done(&mut provisional_ids, &mut in_flight, &raw_id, &call);
                observed.push((done.call, false, done.replaces));
            }
        }

        assert_eq!(observed.len(), 2, "expected provisional start followed by completed call");
        let (start_call, start_provisional, start_replaces) = &observed[0];
        let (done_call, done_provisional, done_replaces) = &observed[1];
        assert!(*start_provisional);
        assert_eq!(*start_replaces, None);
        assert_eq!(start_call.name, "grep");
        assert_ne!(start_call.id, "call_real_0", "compat start without id must synthesize a distinct provisional id");

        assert!(!*done_provisional);
        assert_eq!(done_call.id, "call_real_0");
        assert_eq!(done_call.arguments, json!({ "pattern": "foo" }));
        assert_eq!(
            done_replaces.as_deref(),
            Some(start_call.id.as_str()),
            "renamed compat ToolCallDone must alias the synthesized start id so only one card exists"
        );
        assert!(in_flight.is_empty(), "synthesized compat start must not stay orphaned in flight");
    }

    #[test]
    fn provisional_tool_leaked_and_native_duplicate_keeps_single_card_and_distinct_native_unhijacked() {
        let drive = |wire: &[String]| {
            let profile = CompatProfile::plain("gateway", "https://gateway.invalid/v1", CredentialKind::StaticKey { reauth_on_401: false });
            let mut decoder = ChatDecoder::new(profile, ProviderId::from("gateway")).with_known_tools(HashSet::from(["grep".into()]));
            let mut events = Vec::new();
            for chunk in wire {
                events.extend(decoder.feed(chunk.as_bytes()).expect("decode compat chunk"));
            }
            events.extend(decoder.finish().expect("decode compat finish"));

            let mut provisional_ids = ToolCallIds::new(&[]).in_session(0);
            let mut builder = ResponseBuilder::new("m", ToolCallIds::new(&[]).in_session(0));
            let mut in_flight = Vec::new();
            let mut observed = Vec::new();
            let mut saw_leaked_done = false;

            for event in events {
                match &event {
                    StreamEvent::ToolCallStart { id, name } => {
                        if let Some(provisional) = provisional_tool_call(&mut provisional_ids, &mut in_flight, id, name) {
                            observed.push((provisional, true, None));
                        }
                    }
                    StreamEvent::ToolCallArgsDelta { id, delta } => {
                        record_in_flight_args_delta(&mut in_flight, id, delta);
                    }
                    StreamEvent::ToolCallDone(call) if is_leaked_tool_call_id(&call.id) => {
                        saw_leaked_done = true;
                    }
                    _ => {}
                }
                let raw_done_id = match &event {
                    StreamEvent::ToolCallDone(call) => Some(call.id.clone()),
                    _ => None,
                };
                builder.push(event);
                if let Some(raw_id) = raw_done_id
                    && let Some(call) = builder.so_far().tool_calls.last().cloned()
                {
                    let done = sync_provisional_ids_on_done(&mut provisional_ids, &mut in_flight, &raw_id, &call);
                    observed.push((done.call, false, done.replaces));
                }
            }
            (observed, builder.finish().tool_calls, in_flight, saw_leaked_done)
        };

        // Case 1: Leaked text call duplicates native call (same name + args). ChatDecoder dispatches
        // leaked Done first, suppresses native Done, and returns native ID in ReturnedCalls for commit.
        let duplicate_wire = [
            format!(
                "data: {}\n\n",
                json!({
                    "choices": [{
                        "delta": {
                            "content": "<function_calls><invoke name=\"grep\"><parameter name=\"pattern\">foo</parameter></invoke></function_calls>"
                        },
                        "finish_reason": null
                    }]
                })
            ),
            format!(
                "data: {}\n\n",
                json!({
                    "choices": [{
                        "delta": {
                            "tool_calls": [{
                                "index": 0,
                                "id": "call_native_dup",
                                "type": "function",
                                "function": { "name": "grep", "arguments": "{\"pattern\":\"foo\"}" }
                            }]
                        },
                        "finish_reason": null
                    }]
                })
            ),
            format!("data: {}\n\n", json!({ "choices": [{ "delta": {}, "finish_reason": "tool_calls" }] })),
            "data: [DONE]\n\n".to_owned(),
        ];
        let (observed, committed, in_flight, saw_leaked_done) = drive(&duplicate_wire);
        assert!(saw_leaked_done, "decoder must have dispatched the text-recovered duplicate call");
        assert!(in_flight.is_empty(), "native start must be consumed when matched by its leaked duplicate");
        assert_eq!(committed.len(), 1, "deduped commit keeps only the native call");
        assert_eq!(committed[0].id, "call_native_dup");
        assert_eq!(observed.len(), 2, "only start + done for the single call");
        assert!(observed[0].1);
        assert_eq!(observed[0].0.id, "call_native_dup");
        assert!(!observed[1].1);
        assert_eq!(observed[1].0.id, "call_native_dup", "leaked duplicate must re-attribute onto the live native card so commit updates the single card");
        assert_eq!(observed[1].2, None);

        // Case 2: Leaked text call has the SAME tool name as a native call, but DIFFERENT arguments.
        // Leaked Done MUST NOT hijack the native start; both calls remain distinct through commit.
        let distinct_wire = [
            format!(
                "data: {}\n\n",
                json!({
                    "choices": [{
                        "delta": {
                            "content": "<function_calls><invoke name=\"grep\"><parameter name=\"pattern\">leaked_arg</parameter></invoke></function_calls>"
                        },
                        "finish_reason": null
                    }]
                })
            ),
            format!(
                "data: {}\n\n",
                json!({
                    "choices": [{
                        "delta": {
                            "tool_calls": [{
                                "index": 0,
                                "id": "call_native_distinct",
                                "type": "function",
                                "function": { "name": "grep", "arguments": "{\"pattern\":\"native_arg\"}" }
                            }]
                        },
                        "finish_reason": null
                    }]
                })
            ),
            format!("data: {}\n\n", json!({ "choices": [{ "delta": {}, "finish_reason": "tool_calls" }] })),
            "data: [DONE]\n\n".to_owned(),
        ];
        let (observed2, committed2, in_flight2, saw_leaked_done2) = drive(&distinct_wire);
        assert!(saw_leaked_done2);
        assert!(in_flight2.is_empty());
        assert_eq!(committed2.len(), 2, "distinct native and leaked calls both commit");
        assert_eq!(observed2.len(), 3, "native start + leaked done + native done");
        assert_eq!(observed2[0].0.id, "call_native_distinct");
        assert!(is_leaked_tool_call_id(&observed2[1].0.id), "distinct leaked call keeps its own id");
        assert_eq!(observed2[1].2, None, "distinct leaked call must not hijack native start");
        assert_eq!(observed2[2].0.id, "call_native_distinct");
        assert_eq!(observed2[2].2, None);
    }

    #[tokio::test(start_paused = true)]
    async fn provisional_tool_only_stream_cut_retry_emits_attempt_display_settled() {
        struct FixedClock;
        impl Clock for FixedClock {
            fn now_ms(&self) -> i64 {
                1_000
            }
        }
        struct HalfJitter;
        impl JitterSource for HalfJitter {
            fn draw(&self) -> f64 {
                0.5
            }
        }
        struct InstantWait;
        #[async_trait]
        impl RetryWait for InstantWait {
            async fn wait(&self, _delay: Duration) {}
        }
        struct EmptySteer;
        #[async_trait]
        impl SteerSource for EmptySteer {
            async fn drain(&self, _request: DrainRequest) -> Vec<SteerEntry> {
                Vec::new()
            }
        }
        #[derive(Default)]
        struct NoRetractObserver {
            events: Mutex<Vec<RunEvent>>,
        }
        impl RunObserver for NoRetractObserver {
            fn event(&self, event: RunEvent) {
                self.events.lock().unwrap().push(event);
            }
            fn can_retract(&self) -> bool {
                false
            }
            fn retract_text(&self, _retraction: TextRetraction) -> Retracted {
                Retracted::Refused
            }
        }
        #[derive(Default)]
        struct MemorySink {
            ids: AtomicU64,
        }
        #[async_trait]
        impl TranscriptSink for MemorySink {
            async fn commit(&self, _message: &AgentMessage) -> Result<Ticket, CommitError> {
                Ok(Ticket(self.ids.fetch_add(1, Ordering::Relaxed) + 1))
            }
            fn replace(&self, _messages: &[AgentMessage], _rewrite: &Rewrite) {}
            fn message_id(&self) -> String {
                format!("m{}", self.ids.fetch_add(1, Ordering::Relaxed) + 1)
            }
            async fn durable(&self, _ticket: Ticket) {}
        }
        struct VecStream(VecDeque<StreamEvent>);
        #[async_trait]
        impl ModelStream for VecStream {
            async fn next(&mut self) -> Option<Result<StreamEvent, ProviderError>> {
                self.0.pop_front().map(Ok)
            }
            fn delivery(&self) -> mixdog_core_api::domain::provider::DeliveryState {
                mixdog_core_api::domain::provider::DeliveryState::Accepted
            }
            fn on_wire_left(&mut self, _left: Arc<dyn Fn() + Send + Sync>) {}
        }
        struct TwoAttemptProvider {
            id: ProviderId,
            codec: MockCodec,
            policy: RetryPolicy,
            keepalive: KeepaliveSchedule,
            attempts: Mutex<VecDeque<Vec<StreamEvent>>>,
            calls: AtomicU64,
        }
        #[async_trait]
        impl ProviderAdapter for TwoAttemptProvider {
            fn id(&self) -> &ProviderId {
                &self.id
            }
            fn codec(&self) -> &dyn WireCodec {
                &self.codec
            }
            fn retry_policy(&self) -> &RetryPolicy {
                &self.policy
            }
            fn keepalive(&self) -> &KeepaliveSchedule {
                &self.keepalive
            }
            async fn attempt(&self, _request: Arc<ModelRequest>) -> Result<Box<dyn ModelStream>, ProviderError> {
                self.calls.fetch_add(1, Ordering::SeqCst);
                let events = self.attempts.lock().unwrap().pop_front().expect("scripted attempt");
                Ok(Box::new(VecStream(events.into())))
            }
            fn release_send(&self, _group: &str) {}
        }

        let observer = Arc::new(NoRetractObserver::default());
        let provider = Arc::new(TwoAttemptProvider {
            id: ProviderId::from("test-provider"),
            codec: MockCodec,
            policy: RetryPolicy::codex_default(),
            keepalive: KeepaliveSchedule::SPEC,
            attempts: Mutex::new(VecDeque::from([
                // Attempt 1: tool-only stream that emits ToolCallStart and cuts (EOF without Completed -> TruncatedStream).
                vec![StreamEvent::ToolCallStart { id: "call_cut_1".into(), name: "read".into() }],
                // Attempt 2: clean retry completion.
                vec![
                    StreamEvent::TextDelta("recovered".into()),
                    StreamEvent::Completed { stop: Some(StopReason::EndTurn), pricing_model: None, request_ms: None },
                ],
            ])),
            calls: AtomicU64::new(0),
        });

        let env = RunEnv {
            clock: Arc::new(FixedClock),
            jitter: Arc::new(HalfJitter),
            waiter: Arc::new(InstantWait),
            decider: Arc::new(mixdog_ai::retry::StandardRetryDecider),
            steer: Arc::new(EmptySteer),
            observer: observer.clone(),
            sink: Arc::new(MemorySink::default()),
            gate: Arc::new(AllowAll),
            guards: Arc::new(NoGuards),
            compactor: None,
            route: None,
            skills: None,
            hooks: None,
            reuse: None,
            reactions: None,
            tail: None,
            mcp: None,
            side: None,
            step_judge: None,
            artifacts: None,
            images: None,
            failures: None,
        };
        let tokens = mixdog_rt::testing::tokens();
        let tool_env = ToolEnv {
            thread_id: ThreadId::from("t-cut"),
            turn_id: TurnId::from("r-cut"),
            cwd: mixdog_core_api::domain::common::AbsPath::new(std::env::temp_dir()).expect("temp cwd"),
            surface: SurfaceKind::Lead,
            io: ToolIo { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io },
            approvals: Arc::new(MockApprovalGate::default()),
            files: Arc::new(MockFileService::default()),
            processes: Arc::new(MockProcessManager::default()),
            progress: Arc::new(MockProgress::default()),
            deadline_of: None,
            notify: None,
            review: None,
            background: None,
        };
        let config = RunConfig::new(ThreadId::from("t-cut"), TurnId::from("r-cut"), "test-model");
        let run = Run::new(
            env,
            CancellationToken::new(),
            provider.clone(),
            ToolSet::with_builtins(Vec::new(), Vec::new()),
            tool_env,
            config,
            vec![AgentMessage::user("go")],
            RunCarry::default(),
        );

        let output = run.run().await.expect("retry after tool-only stream cut succeeds");
        assert_eq!(output.response.content, "recovered");
        assert_eq!(provider.calls.load(Ordering::SeqCst), 2, "production retry path must issue second attempt");

        let events = observer.events.lock().unwrap().clone();
        let start_idx = events
            .iter()
            .position(|e| matches!(e, RunEvent::ToolCallObserved { call, provisional: true, .. } if call.id == "call_cut_1"))
            .expect("attempt 1 emitted provisional ToolCallObserved");
        let settle_idx = events
            .iter()
            .position(|e| matches!(e, RunEvent::AttemptDisplaySettled))
            .expect("tool-only cut retry must emit AttemptDisplaySettled to settle the cut call's provisional card");
        let retry_text_idx = events.iter().position(|e| matches!(e, RunEvent::TextDelta(t) if t == "recovered")).expect("attempt 2 emitted recovered text");
        assert!(start_idx < settle_idx && settle_idx < retry_text_idx, "AttemptDisplaySettled must fire between attempt 1 cut and attempt 2 output");
    }

    #[test]
    fn provisional_tool_interleaved_compat_renames_bind_exact_starts() {
        let profile = CompatProfile::plain("gateway", "https://gateway.invalid/v1", CredentialKind::StaticKey { reauth_on_401: false });
        let mut decoder = ChatDecoder::new(profile, ProviderId::from("gateway"));
        let wire = [
            format!(
                "data: {}\n\n",
                json!({
                    "choices": [{
                        "delta": { "tool_calls": [{ "index": 0, "type": "function", "function": { "name": "grep", "arguments": "{\"path\":\"a\"" } }] },
                        "finish_reason": null
                    }]
                })
            ),
            format!(
                "data: {}\n\n",
                json!({
                    "choices": [{
                        "delta": { "tool_calls": [{ "index": 1, "type": "function", "function": { "name": "grep", "arguments": "{\"path\":\"b\"" } }] },
                        "finish_reason": null
                    }]
                })
            ),
            format!(
                "data: {}\n\n",
                json!({
                    "choices": [{
                        "delta": { "tool_calls": [{ "index": 1, "id": "call_real_1", "function": { "arguments": "}" } }] },
                        "finish_reason": null
                    }]
                })
            ),
            format!(
                "data: {}\n\n",
                json!({
                    "choices": [{
                        "delta": { "tool_calls": [{ "index": 0, "id": "call_real_0", "function": { "arguments": "}" } }] },
                        "finish_reason": null
                    }]
                })
            ),
            format!("data: {}\n\n", json!({ "choices": [{ "delta": {}, "finish_reason": "tool_calls" }] })),
            "data: [DONE]\n\n".to_owned(),
        ];

        let mut events = Vec::new();
        for chunk in &wire {
            events.extend(decoder.feed(chunk.as_bytes()).expect("decode chunk"));
        }
        events.extend(decoder.finish().expect("finish"));

        let mut provisional_ids = ToolCallIds::new(&[]).in_session(0);
        let mut builder = ResponseBuilder::new("m", ToolCallIds::new(&[]).in_session(0));
        let mut in_flight = Vec::new();
        let mut observed_cards = Vec::new();
        let mut observed_done_ids = HashSet::new();
        let mut observed = Vec::new();

        for event in events {
            match &event {
                StreamEvent::ToolCallStart { id, name } => {
                    if let Some(provisional) = provisional_tool_call(&mut provisional_ids, &mut in_flight, id, name) {
                        observed.push((provisional, true, None));
                    }
                }
                StreamEvent::ToolCallArgsDelta { id, delta } => {
                    record_in_flight_args_delta(&mut in_flight, id, delta);
                }
                _ => {}
            }
            let raw_done_id = match &event {
                StreamEvent::ToolCallDone(call) => Some(call.id.clone()),
                _ => None,
            };
            let is_returned_calls = matches!(&event, StreamEvent::ReturnedCalls(_));
            builder.push(event);
            if let Some(raw_id) = raw_done_id
                && let Some(call) = builder.so_far().tool_calls.last().cloned()
            {
                let done = sync_provisional_ids_on_done(&mut provisional_ids, &mut in_flight, &raw_id, &call);
                observed_done_ids.insert(done.call.id.clone());
                observed_cards.push(ObservedToolCard {
                    resolved_id: done.call.id.clone(),
                    name: done.call.name.clone(),
                    arguments: done.call.arguments.clone(),
                });
                observed.push((done.call, false, done.replaces));
            }
            if is_returned_calls {
                let final_calls = builder.so_far().tool_calls.clone();
                for done in reconcile_returned_calls(&mut in_flight, &mut observed_cards, &mut observed_done_ids, &final_calls) {
                    observed.push((done.call, false, done.replaces));
                }
            }
        }

        assert!(in_flight.is_empty());
        assert_eq!(observed.len(), 4, "two starts and two completions: {observed:?}");
        let start_0 = observed[0].0.id.clone();
        let start_1 = observed[1].0.id.clone();
        assert_ne!(start_0, start_1);
        let done_0 = observed.iter().find(|(c, prov, _)| !prov && c.id == "call_real_0").expect("done 0");
        let done_1 = observed.iter().find(|(c, prov, _)| !prov && c.id == "call_real_1").expect("done 1");
        assert_eq!(done_0.0.arguments, json!({ "path": "a" }));
        assert_eq!(done_0.2.as_deref(), Some(start_0.as_str()), "index 0 must stay bound to index 0's synthesized start");
        assert_eq!(done_1.0.arguments, json!({ "path": "b" }));
        assert_eq!(done_1.2.as_deref(), Some(start_1.as_str()), "index 1 must stay bound to index 1's synthesized start");
    }

    #[tokio::test(start_paused = true)]
    async fn provisional_tool_compat_id_only_rename_with_leaked_duplicate_keeps_single_card() {
        let profile = CompatProfile::plain("gateway", "https://gateway.invalid/v1", CredentialKind::StaticKey { reauth_on_401: false });
        let mut decoder = ChatDecoder::new(profile, ProviderId::from("gateway")).with_known_tools(HashSet::from(["grep".into()]));
        let wire = [
            format!(
                "data: {}\n\n",
                json!({
                    "choices": [{
                        "delta": { "content": "<function_calls><invoke name=\"grep\"><parameter name=\"pattern\">foo</parameter></invoke></function_calls>" },
                        "finish_reason": null
                    }]
                })
            ),
            format!(
                "data: {}\n\n",
                json!({
                    "choices": [{
                        "delta": { "tool_calls": [{ "index": 0, "type": "function", "function": { "name": "grep", "arguments": "{\"pattern\":\"foo\"}" } }] },
                        "finish_reason": null
                    }]
                })
            ),
            // ID-only rename chunk with no argument fragments after arguments finished streaming.
            format!(
                "data: {}\n\n",
                json!({
                    "choices": [{
                        "delta": { "tool_calls": [{ "index": 0, "id": "call_real_id_only" }] },
                        "finish_reason": null
                    }]
                })
            ),
            format!("data: {}\n\n", json!({ "choices": [{ "delta": {}, "finish_reason": "tool_calls" }] })),
            "data: [DONE]\n\n".to_owned(),
        ];
        let mut attempt_1 = Vec::new();
        for chunk in &wire {
            attempt_1.extend(decoder.feed(chunk.as_bytes()).expect("decode chunk"));
        }
        attempt_1.extend(decoder.finish().expect("finish"));
        let synth_id = attempt_1
            .iter()
            .find_map(|e| match e {
                StreamEvent::ToolCallStart { id, .. } => Some(id.clone()),
                _ => None,
            })
            .expect("compat synthesized start id");
        assert_ne!(synth_id, "call_real_id_only");

        let (events, committed) = run_scripted_attempts(vec![
            attempt_1,
            vec![StreamEvent::TextDelta("all done".into()), StreamEvent::Completed { stop: Some(StopReason::EndTurn), pricing_model: None, request_ms: None }],
        ])
        .await;

        let tool_events: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                RunEvent::ToolCallObserved { call, provisional, replaces } => Some((call.id.clone(), *provisional, replaces.clone())),
                _ => None,
            })
            .collect();
        assert!(
            tool_events.iter().any(|(id, prov, replaces)| id == "call_real_id_only" && !prov && replaces.as_deref() == Some(synth_id.as_str())),
            "ReturnedCalls must collapse the compat ID-only rename + leaked duplicate onto the single card: {tool_events:?}"
        );
        assert!(tool_events.iter().all(|(id, _, _)| !is_leaked_tool_call_id(id)), "no orphan leaked card may be emitted: {tool_events:?}");
        let assistant_call_ids: Vec<String> = committed.iter().flat_map(|msg| msg.tool_calls().iter().map(|c| c.id.clone())).collect();
        assert_eq!(assistant_call_ids, vec!["call_real_id_only".to_owned()]);
    }

    #[tokio::test(start_paused = true)]
    async fn provisional_tool_cursor_leaked_before_native_reconciles_single_card() {
        let attempt_1 = vec![
            StreamEvent::ToolCallDone(ToolCall {
                id: "call_leaked_cursor_1".into(),
                name: "lookup".into(),
                arguments: json!({ "key": "a" }),
                native_type: None,
            }),
            StreamEvent::ReturnedCalls(vec![ToolCall {
                id: "call_native_cursor_1".into(),
                name: "lookup".into(),
                arguments: json!({ "key": "a" }),
                native_type: None,
            }]),
            StreamEvent::Completed { stop: Some(StopReason::ToolUse), pricing_model: None, request_ms: None },
        ];

        let (events, committed) = run_scripted_attempts(vec![
            attempt_1,
            vec![StreamEvent::TextDelta("done".into()), StreamEvent::Completed { stop: Some(StopReason::EndTurn), pricing_model: None, request_ms: None }],
        ])
        .await;

        let tool_events: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                RunEvent::ToolCallObserved { call, provisional, replaces } => Some((call.id.clone(), *provisional, replaces.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(
            tool_events,
            vec![("call_leaked_cursor_1".to_owned(), false, None), ("call_native_cursor_1".to_owned(), false, Some("call_leaked_cursor_1".to_owned())),],
            "Cursor leaked-before-native must replace the leaked card in place via ReturnedCalls"
        );
        let assistant_call_ids: Vec<String> = committed.iter().flat_map(|msg| msg.tool_calls().iter().map(|c| c.id.clone())).collect();
        assert_eq!(assistant_call_ids, vec!["call_native_cursor_1".to_owned()]);
    }

    #[tokio::test(start_paused = true)]
    async fn provisional_tool_partial_recovery_after_done_a_and_start_b_proceeds_with_a_only() {
        let attempt_1 = vec![
            StreamEvent::ToolCallStart { id: "call_a".into(), name: "read".into() },
            StreamEvent::ToolCallDone(ToolCall { id: "call_a".into(), name: "read".into(), arguments: json!({ "file_path": "a.rs" }), native_type: None }),
            StreamEvent::ToolCallStart { id: "call_b".into(), name: "grep".into() },
            // EOF without Completed -> TruncatedStream after Done(A) + Start(B).
        ];

        let (events, committed) = run_scripted_attempts(vec![
            attempt_1,
            vec![
                StreamEvent::TextDelta("after partial recovery".into()),
                StreamEvent::Completed { stop: Some(StopReason::EndTurn), pricing_model: None, request_ms: None },
            ],
        ])
        .await;

        assert!(
            events.iter().any(|e| matches!(e, RunEvent::PartialToolRecovery(r) if r.tool_calls == 1)),
            "partial recovery must proceed with completed call A: {events:?}"
        );
        let assistant_call_ids: Vec<String> = committed.iter().flat_map(|msg| msg.tool_calls().iter().map(|c| c.id.clone())).collect();
        assert_eq!(assistant_call_ids, vec!["call_a".to_owned()], "only completed call A commits; unfinished call B is omitted");
    }

    #[tokio::test(start_paused = true)]
    async fn a_streamed_call_raises_its_subject_preview_bounded_by_the_preview_not_the_arguments() {
        let body = format!("\"content\":\"{}\"}}", "x".repeat(4096));
        let mut attempt_1 = vec![
            StreamEvent::ToolCallStart { id: "call_a".into(), name: "write".into() },
            StreamEvent::ToolCallArgsDelta { id: "call_a".into(), delta: "{\"file_".into() },
            StreamEvent::ToolCallArgsDelta { id: "call_unknown".into(), delta: "{}".into() },
            StreamEvent::ToolCallArgsDelta { id: "call_a".into(), delta: "path\":\"a.rs\",".into() },
        ];
        // The body after the subject, a fragment at a time, as a large write streams.
        attempt_1.extend(
            body.as_bytes().chunks(16).map(|chunk| StreamEvent::ToolCallArgsDelta { id: "call_a".into(), delta: String::from_utf8(chunk.to_vec()).unwrap() }),
        );
        attempt_1.extend([
            StreamEvent::ToolCallStart { id: "call_b".into(), name: "deploy".into() },
            StreamEvent::ToolCallArgsDelta { id: "call_b".into(), delta: "{\"token\":\"s3cr3t\"}".into() },
            StreamEvent::ToolCallDone(ToolCall {
                id: "call_a".into(),
                name: "write".into(),
                arguments: json!({ "file_path": "a.rs", "content": "x".repeat(4096) }),
                native_type: None,
            }),
            StreamEvent::ToolCallDone(ToolCall { id: "call_b".into(), name: "deploy".into(), arguments: json!({ "token": "s3cr3t" }), native_type: None }),
            StreamEvent::ToolCallArgsDelta { id: "call_a".into(), delta: "late".into() },
            StreamEvent::Completed { stop: Some(StopReason::ToolUse), pricing_model: None, request_ms: None },
        ]);
        let (events, committed) = run_scripted_attempts(vec![
            attempt_1,
            vec![StreamEvent::TextDelta("done".into()), StreamEvent::Completed { stop: Some(StopReason::EndTurn), pricing_model: None, request_ms: None }],
        ])
        .await;

        let start = events
            .iter()
            .find_map(|e| match e {
                RunEvent::ToolCallObserved { call, provisional: true, .. } => Some(call.id.clone()),
                _ => None,
            })
            .expect("provisional start");
        let previews: Vec<(String, serde_json::Value)> = events
            .iter()
            .filter_map(|e| match e {
                RunEvent::ToolCallArgsPreview { id, preview } => Some((id.clone(), preview.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(
            previews,
            vec![(start, json!({ "file_path": "a.rs" }))],
            "the started call's subject once, under its provisional id: nothing of its body, of a tool with no known subject, or after it completed"
        );
        let arguments: Vec<serde_json::Value> = committed.iter().flat_map(|msg| msg.tool_calls().iter().map(|c| c.arguments.clone())).collect();
        assert_eq!(
            arguments,
            vec![json!({ "file_path": "a.rs", "content": "x".repeat(4096) }), json!({ "token": "s3cr3t" })],
            "the committed calls carry the completed arguments"
        );
    }

    async fn run_scripted_attempts(attempts: Vec<Vec<StreamEvent>>) -> (Vec<RunEvent>, Vec<AgentMessage>) {
        struct FixedClock;
        impl Clock for FixedClock {
            fn now_ms(&self) -> i64 {
                1_000
            }
        }
        struct HalfJitter;
        impl JitterSource for HalfJitter {
            fn draw(&self) -> f64 {
                0.5
            }
        }
        struct InstantWait;
        #[async_trait]
        impl RetryWait for InstantWait {
            async fn wait(&self, _delay: Duration) {}
        }
        struct EmptySteer;
        #[async_trait]
        impl SteerSource for EmptySteer {
            async fn drain(&self, _request: DrainRequest) -> Vec<SteerEntry> {
                Vec::new()
            }
        }
        #[derive(Default)]
        struct RecordingObserver {
            events: Mutex<Vec<RunEvent>>,
        }
        impl RunObserver for RecordingObserver {
            fn event(&self, event: RunEvent) {
                self.events.lock().unwrap().push(event);
            }
            fn can_retract(&self) -> bool {
                false
            }
            fn retract_text(&self, _retraction: TextRetraction) -> Retracted {
                Retracted::Refused
            }
        }
        #[derive(Default)]
        struct RecordingSink {
            ids: AtomicU64,
            committed: Mutex<Vec<AgentMessage>>,
        }
        #[async_trait]
        impl TranscriptSink for RecordingSink {
            async fn commit(&self, message: &AgentMessage) -> Result<Ticket, CommitError> {
                self.committed.lock().unwrap().push(message.clone());
                Ok(Ticket(self.ids.fetch_add(1, Ordering::Relaxed) + 1))
            }
            fn replace(&self, _messages: &[AgentMessage], _rewrite: &Rewrite) {}
            fn message_id(&self) -> String {
                format!("m{}", self.ids.fetch_add(1, Ordering::Relaxed) + 1)
            }
            async fn durable(&self, _ticket: Ticket) {}
        }
        struct VecStream(VecDeque<StreamEvent>);
        #[async_trait]
        impl ModelStream for VecStream {
            async fn next(&mut self) -> Option<Result<StreamEvent, ProviderError>> {
                self.0.pop_front().map(Ok)
            }
            fn delivery(&self) -> mixdog_core_api::domain::provider::DeliveryState {
                mixdog_core_api::domain::provider::DeliveryState::Accepted
            }
            fn on_wire_left(&mut self, _left: Arc<dyn Fn() + Send + Sync>) {}
        }
        struct ScriptedProvider {
            id: ProviderId,
            codec: MockCodec,
            policy: RetryPolicy,
            keepalive: KeepaliveSchedule,
            attempts: Mutex<VecDeque<Vec<StreamEvent>>>,
        }
        #[async_trait]
        impl ProviderAdapter for ScriptedProvider {
            fn id(&self) -> &ProviderId {
                &self.id
            }
            fn codec(&self) -> &dyn WireCodec {
                &self.codec
            }
            fn retry_policy(&self) -> &RetryPolicy {
                &self.policy
            }
            fn keepalive(&self) -> &KeepaliveSchedule {
                &self.keepalive
            }
            async fn attempt(&self, _request: Arc<ModelRequest>) -> Result<Box<dyn ModelStream>, ProviderError> {
                let events = self.attempts.lock().unwrap().pop_front().expect("scripted attempt");
                Ok(Box::new(VecStream(events.into())))
            }
            fn release_send(&self, _group: &str) {}
        }

        let observer = Arc::new(RecordingObserver::default());
        let sink = Arc::new(RecordingSink::default());
        let provider = Arc::new(ScriptedProvider {
            id: ProviderId::from("test-provider"),
            codec: MockCodec,
            policy: RetryPolicy::codex_default(),
            keepalive: KeepaliveSchedule::SPEC,
            attempts: Mutex::new(attempts.into()),
        });
        let env = RunEnv {
            clock: Arc::new(FixedClock),
            jitter: Arc::new(HalfJitter),
            waiter: Arc::new(InstantWait),
            decider: Arc::new(mixdog_ai::retry::StandardRetryDecider),
            steer: Arc::new(EmptySteer),
            observer: observer.clone(),
            sink: sink.clone(),
            gate: Arc::new(AllowAll),
            guards: Arc::new(NoGuards),
            compactor: None,
            route: None,
            skills: None,
            hooks: None,
            reuse: None,
            reactions: None,
            tail: None,
            mcp: None,
            side: None,
            step_judge: None,
            artifacts: None,
            images: None,
            failures: None,
        };
        let tokens = mixdog_rt::testing::tokens();
        let tool_env = ToolEnv {
            thread_id: ThreadId::from("t-prov"),
            turn_id: TurnId::from("r-prov"),
            cwd: mixdog_core_api::domain::common::AbsPath::new(std::env::temp_dir()).expect("temp cwd"),
            surface: SurfaceKind::Lead,
            io: ToolIo { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io },
            approvals: Arc::new(MockApprovalGate::default()),
            files: Arc::new(MockFileService::default()),
            processes: Arc::new(MockProcessManager::default()),
            progress: Arc::new(MockProgress::default()),
            deadline_of: None,
            notify: None,
            review: None,
            background: None,
        };
        let config = RunConfig::new(ThreadId::from("t-prov"), TurnId::from("r-prov"), "test-model");
        let run = Run::new(
            env,
            CancellationToken::new(),
            provider,
            ToolSet::with_builtins(Vec::new(), Vec::new()),
            tool_env,
            config,
            vec![AgentMessage::user("go")],
            RunCarry::default(),
        );
        run.run().await.expect("scripted run completes");
        (observer.events.lock().unwrap().clone(), sink.committed.lock().unwrap().clone())
    }

    #[tokio::test]
    async fn provisional_tool_interleaved_identical_args_starts_1_0_completions_0_1_no_swap() {
        let profile = CompatProfile::plain("gateway", "https://gateway.invalid/v1", CredentialKind::StaticKey { reauth_on_401: false });
        let mut decoder = ChatDecoder::new(profile, ProviderId::from("gateway"));
        let chunks = [
            serde_json::json!({
                "choices": [{
                    "delta": { "tool_calls": [{ "index": 0, "type": "function" }] },
                    "finish_reason": null
                }]
            }),
            serde_json::json!({
                "choices": [{
                    "delta": { "tool_calls": [{ "index": 1, "type": "function", "function": { "name": "lookup", "arguments": "{}" } }] },
                    "finish_reason": null
                }]
            }),
            serde_json::json!({
                "choices": [{
                    "delta": { "tool_calls": [{ "index": 0, "function": { "name": "lookup", "arguments": "{}" } }] },
                    "finish_reason": null
                }]
            }),
            serde_json::json!({
                "choices": [{
                    "delta": { "tool_calls": [{ "index": 0, "id": "call_real_0" }] },
                    "finish_reason": null
                }]
            }),
            serde_json::json!({
                "choices": [{
                    "delta": { "tool_calls": [{ "index": 1, "id": "call_real_1" }] },
                    "finish_reason": null
                }]
            }),
            serde_json::json!({ "choices": [{ "delta": {}, "finish_reason": "tool_calls" }] }),
        ];
        let mut attempt1 = Vec::new();
        for chunk in &chunks {
            let line = format!("data: {chunk}\n\n");
            attempt1.extend(decoder.feed(line.as_bytes()).expect("decode chunk"));
        }
        attempt1.extend(decoder.feed(b"data: [DONE]\n\n").expect("decode done"));
        attempt1.extend(decoder.finish().expect("finish"));
        let attempt2 =
            vec![StreamEvent::TextDelta("done".into()), StreamEvent::Completed { stop: Some(StopReason::EndTurn), pricing_model: None, request_ms: Some(1) }];

        let (events, _) = run_scripted_attempts(vec![attempt1, attempt2]).await;
        let observed: Vec<(String, bool, Option<String>)> = events
            .iter()
            .filter_map(|e| match e {
                RunEvent::ToolCallObserved { call, provisional, replaces } => Some((call.id.clone(), *provisional, replaces.clone())),
                _ => None,
            })
            .collect();
        let starts: Vec<&str> = observed.iter().filter(|(_, p, _)| *p).map(|(id, _, _)| id.as_str()).collect();
        assert_eq!(starts.len(), 2, "two provisional starts: {observed:?}");
        let started_index_1 = starts[0];
        let started_index_0 = starts[1];

        let dones: Vec<(&str, Option<&str>)> = observed.iter().filter(|(_, p, _)| !*p).map(|(id, _, r)| (id.as_str(), r.as_deref())).collect();
        assert_eq!(
            dones,
            vec![("call_real_0", Some(started_index_0)), ("call_real_1", Some(started_index_1))],
            "completions [0, 1] must bind to [started_0, started_1] without swapping despite identical (name, args)"
        );
    }
}
