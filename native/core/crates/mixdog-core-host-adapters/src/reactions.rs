//! `Reactions`: which tool calls are emoji reactions, what each one hit, and which transcript
//! messages a reaction can answer (`runtime-core/reaction-tool-defs.mjs`,
//! `session/message-reactions.mjs`, `loop/no-tool-turn.mjs`).
//!
//! `AgentMessage` carries no free-form meta, so what Node reads from `meta` (the room-row
//! source, `transcript.roomRow`, `synthetic`, `fromAgent`, `routineTrigger`) comes from the
//! session through [`MessageFacts`], keyed by the message id.

// Transparent callback/state names; existing ownership and call signatures are unchanged.
type ReactionCacheState = (HashMap<(String, String), (String, bool)>, VecDeque<(String, String)>);

use std::collections::HashMap;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::Mutex;

use mixdog_agent::env::ReactionTarget;
use mixdog_agent::env::Reactions;
use mixdog_agent::message::AgentMessage;
use mixdog_agent::message::Source;
use mixdog_core_api::domain::provider::Role;
use mixdog_core_api::domain::provider::ToolCall;
use mixdog_protocol::message_class::js::truthy;
use serde_json::Value;

use mixdog_core_session::session::StoredRows;

pub const REACTION_TOOL_NAME: &str = "react";
/// `ROOM_ROW_SOURCE` (`agent-room.mjs`).
const ROOM_ROW_SOURCE: &str = "agent-room";
/// Records held at once; the oldest is dropped past it.
const TARGET_CAP: usize = 256;

pub trait MessageFacts: Send + Sync {
    /// `meta.transcript.roomRow`: the newest room-log user row a room member's prompt shows.
    fn room_row(&self, message_id: &str) -> Option<String>;
    /// For a room-log row (`meta.source == 'agent-room'`): whether it is a user's own row
    /// (`room.kind == 'user'` and not `fromSession`). `None` for any other message.
    fn room_row_is_user(&self, message_id: &str) -> Option<bool>;
    /// `meta.synthetic`, `transcript.fromAgent` or `transcript.routineTrigger`.
    fn not_user_written(&self, message_id: &str) -> bool;
}

/// Facts for a session without rooms: every message is an ordinary chat message.
pub struct NoMessageFacts;

impl MessageFacts for NoMessageFacts {
    fn room_row(&self, _: &str) -> Option<String> {
        None
    }
    fn room_row_is_user(&self, _: &str) -> Option<bool> {
        None
    }
    fn not_user_written(&self, _: &str) -> bool {
        false
    }
}

/// The facts as Node reads them off the message in hand: the run's [`StoredRows`] holds the exact
/// stored body of every message the turn holds (read back from the store, or committed by the run).
/// A message the run never registered has no facts.
impl MessageFacts for StoredRows {
    /// `roomRowOf` (`no-tool-turn.mjs`): `meta.transcript.roomRow`.
    fn room_row(&self, message_id: &str) -> Option<String> {
        self.with_body(message_id, |body| body.get("meta").and_then(|meta| meta.pointer("/transcript/roomRow")).and_then(Value::as_str).map(str::to_owned))
            .flatten()
    }

    /// `isRoomRowMessage` (`meta.source === 'agent-room' && Boolean(meta.room?.kind)`), then
    /// `meta.room.kind === 'user' && !meta.room.fromSession` (`isReactableMessage`).
    fn room_row_is_user(&self, message_id: &str) -> Option<bool> {
        self.with_body(message_id, |body| {
            let meta = body.get("meta")?;
            let room = meta.get("room");
            let kind = room.and_then(|room| room.get("kind"));
            if meta.get("source").and_then(Value::as_str) != Some(ROOM_ROW_SOURCE) || !truthy(kind) {
                return None;
            }
            Some(kind.and_then(Value::as_str) == Some("user") && !truthy(room.and_then(|room| room.get("fromSession"))))
        })
        .flatten()
    }

    /// `meta.synthetic === true || transcript.fromAgent || transcript.routineTrigger`.
    fn not_user_written(&self, message_id: &str) -> bool {
        self.with_body(message_id, |body| {
            let Some(meta) = body.get("meta") else { return false };
            let transcript = meta.get("transcript");
            meta.get("synthetic") == Some(&Value::Bool(true))
                || truthy(transcript.and_then(|t| t.get("fromAgent")))
                || truthy(transcript.and_then(|t| t.get("routineTrigger")))
        })
        .unwrap_or(false)
    }
}

/// What successful react calls hit, process-wide and keyed by session and call id
/// (`reactionTargets` in `reaction-tool-defs.mjs`): the react tool records a target here from
/// whatever task serves the call, and the loop of that session takes it. One value is shared by
/// the react tool and every turn's [`LoopReactions`].
#[derive(Default)]
pub struct ReactionTargets {
    inner: Mutex<ReactionCacheState>,
}

impl ReactionTargets {
    pub fn new() -> Self {
        Self::default()
    }

    /// `noteReactionTarget`: the message a successful call landed on.
    pub fn note(&self, session_id: &str, call_id: &str, message_id: &str, room: bool) {
        if session_id.is_empty() || call_id.is_empty() || message_id.is_empty() {
            return;
        }
        let key = (session_id.to_owned(), call_id.to_owned());
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let (map, order) = &mut *guard;
        if map.insert(key.clone(), (message_id.to_owned(), room)).is_none() {
            order.push_back(key);
        }
        while map.len() > TARGET_CAP {
            if let Some(oldest) = order.pop_front() {
                map.remove(&oldest);
            }
        }
    }

    /// `takeReactionTarget`: consumed.
    pub fn take(&self, session_id: &str, call_id: &str) -> Option<ReactionTarget> {
        let key = (session_id.to_owned(), call_id.to_owned());
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let (message_id, room) = guard.0.remove(&key)?;
        guard.1.retain(|k| *k != key);
        Some(ReactionTarget { message_id, room })
    }

    /// `clearReactionTargets`: the session's loop ended, its leftovers go.
    pub fn clear(&self, session_id: &str) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.0.retain(|(session, _), _| session != session_id);
        guard.1.retain(|(session, _)| session != session_id);
    }

    pub fn held(&self) -> usize {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).0.len()
    }
}

/// Clears a session's records when its turn ends, on every exit path (Node clears "whenever the
/// loop ends, success or not").
pub struct ReactionScope {
    targets: Arc<ReactionTargets>,
    session_id: String,
}

impl ReactionScope {
    pub fn new(targets: Arc<ReactionTargets>, session_id: &str) -> Self {
        Self { targets, session_id: session_id.to_owned() }
    }
}

impl Drop for ReactionScope {
    fn drop(&mut self) {
        self.targets.clear(&self.session_id);
    }
}

pub struct LoopReactions {
    session_id: String,
    targets: Arc<ReactionTargets>,
    facts: Arc<dyn MessageFacts>,
    /// `isInternalTranscriptDisplayText`: runtime control rows persisted as user messages.
    is_internal_text: fn(&str) -> bool,
}

impl LoopReactions {
    pub fn new(session_id: &str, targets: Arc<ReactionTargets>, facts: Arc<dyn MessageFacts>, is_internal_text: fn(&str) -> bool) -> Self {
        Self { session_id: session_id.to_owned(), targets, facts, is_internal_text }
    }
}
impl Reactions for LoopReactions {
    /// Direct, or bridged through `call_tool`.
    fn is_reaction_call(&self, call: &ToolCall) -> bool {
        call.name == REACTION_TOOL_NAME || (call.name == "call_tool" && call.arguments.get("name").and_then(|n| n.as_str()) == Some(REACTION_TOOL_NAME))
    }

    fn take_target(&self, call_id: &str) -> Option<ReactionTarget> {
        self.targets.take(&self.session_id, call_id)
    }

    /// A prompt typed or steered into the chat, or the user's own row in a room's log.
    /// Notices, routine fires, posted results and other bots' messages are not.
    fn is_reactable(&self, message: &AgentMessage) -> bool {
        if message.role() != Role::User {
            return false;
        }
        let Some(id) = message.message_id.as_deref().filter(|id| !id.is_empty()) else {
            return false;
        };
        if let Some(user_row) = self.facts.room_row_is_user(id) {
            return user_row;
        }
        if !matches!(message.source, None | Some(Source::Steering)) || self.facts.not_user_written(id) {
            return false;
        }
        !(self.is_internal_text)(&message.text())
    }

    fn room_row(&self, message: &AgentMessage) -> Option<String> {
        let id = message.message_id.as_deref()?;
        self.facts.room_row(id).filter(|row| !row.is_empty())
    }
}
