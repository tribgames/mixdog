//! Ephemeral next-message suggestions. The actor owns eligibility and cancellation; the host owns the model call.

use std::collections::VecDeque;
use std::time::Duration;

use async_trait::async_trait;
use mixdog_core_api::call::Caller;
use mixdog_core_api::ids::{ThreadId, TurnId};
use mixdog_protocol::{MaybeBlob, ThreadItem, UserInput};
use mixdog_rt::CancellationToken;

pub(crate) const TIMEOUT: Duration = Duration::from_secs(10);
const MAX_MESSAGES: usize = 6;
const MAX_CONTEXT_CHARS: usize = 6000;
const MAX_MESSAGE_CHARS: usize = 2000;
const MAX_REQUESTS_PER_TURN: usize = 64;

pub struct PredictionInput {
    pub thread_id: ThreadId,
    pub source: String,
    pub locale: String,
}

#[async_trait]
pub trait PredictionModel: Send + Sync {
    /// False means no enabled, explicitly configured Maintainer route; no context or provider is read.
    fn configured(&self) -> bool;
    async fn generate(&self, input: &PredictionInput, cancel: &CancellationToken) -> Result<Option<String>, String>;
}

struct Client {
    caller: Caller,
    connection: CancellationToken,
    active: Option<(String, CancellationToken)>,
    // Keep cancellations that overtook registration as well as already served ids. Once full, decline further work
    // for this turn instead of forgetting an early cancellation. A new completed turn starts a fresh bounded set.
    seen: Vec<String>,
}

impl Client {
    fn remember(&mut self, id: &str) -> bool {
        if self.seen.iter().any(|seen| seen == id) || self.seen.len() == MAX_REQUESTS_PER_TURN {
            return false;
        }
        self.seen.push(id.to_owned());
        true
    }

    fn stop(&mut self) {
        if let Some((_, cancel)) = self.active.take() {
            cancel.cancel();
        }
    }
}

#[derive(Default)]
pub(crate) struct Predictions {
    pub completed: Option<TurnId>,
    clients: Vec<Client>,
}

impl Predictions {
    pub fn invalidate(&mut self) {
        self.completed = None;
        for client in &mut self.clients {
            client.stop();
        }
        self.clients.clear();
    }

    pub fn completed(&mut self, turn: TurnId) {
        self.invalidate();
        self.completed = Some(turn);
    }

    fn client(&mut self, caller: &Caller, connection: &CancellationToken) -> &mut Client {
        self.clients.retain(|client| !client.connection.is_cancelled());
        let at = match self.clients.iter().position(|client| client.caller == *caller) {
            Some(at) => at,
            None => {
                self.clients.push(Client { caller: caller.clone(), connection: connection.clone(), active: None, seen: Vec::new() });
                self.clients.len() - 1
            }
        };
        &mut self.clients[at]
    }

    pub fn begin(&mut self, caller: &Caller, connection: &CancellationToken, id: &str) -> Option<CancellationToken> {
        if connection.is_cancelled() {
            return None;
        }
        let client = self.client(caller, connection);
        if !client.remember(id) {
            return None;
        }
        client.stop();
        let cancel = connection.child_token();
        client.active = Some((id.to_owned(), cancel.clone()));
        Some(cancel)
    }

    pub fn cancel(&mut self, caller: &Caller, connection: &CancellationToken, id: &str) {
        let client = self.client(caller, connection);
        client.remember(id);
        if client.active.as_ref().is_some_and(|(active, _)| active == id) {
            client.stop();
        }
    }

    pub fn finish(&mut self, caller: &Caller, id: &str) -> bool {
        let Some(client) = self.clients.iter_mut().find(|client| client.caller == *caller) else { return false };
        if !client.active.as_ref().is_some_and(|(active, _)| active == id) {
            return false;
        }
        client.active.take().is_some_and(|(_, cancel)| !cancel.is_cancelled())
    }
}

impl Drop for Predictions {
    fn drop(&mut self) {
        self.invalidate();
    }
}

/// Only recent, visible conversation prose, with no attachment payloads, tools, reasoning or system instructions.
pub(crate) fn context(rows: &VecDeque<super::state::WindowItem>, turn: &TurnId) -> Option<String> {
    let mut messages = Vec::new();
    let mut left = MAX_CONTEXT_CHARS;
    let mut answered = false;
    for row in rows.iter().rev() {
        let (role, text) = match &*row.item {
            ThreadItem::AgentMessage { text: MaybeBlob::Inline(text), meta, .. } => {
                answered |= meta.turn_id.as_ref() == Some(turn) && !text.trim().is_empty();
                ("assistant", text.chars().take(MAX_MESSAGE_CHARS).collect::<String>())
            }
            ThreadItem::UserMessage { content, counts_for_prompt_history: true, .. } => {
                let text: String = content
                    .iter()
                    .filter_map(|part| match part {
                        UserInput::Text { text } => Some(text.as_str()),
                        _ => None,
                    })
                    .flat_map(str::chars)
                    .take(MAX_MESSAGE_CHARS)
                    .collect();
                ("user", text)
            }
            _ => continue,
        };
        if text.trim().is_empty() {
            continue;
        }
        let text: String = text.chars().take(left).collect();
        left -= text.chars().count();
        messages.push(serde_json::json!({ "role": role, "text": text }));
        if messages.len() == MAX_MESSAGES || left == 0 {
            break;
        }
    }
    if !answered {
        return None;
    }
    messages.reverse();
    Some(serde_json::Value::Array(messages).to_string())
}

/// A single short plain-text message, never a model's fenced block, list or explanation.
pub fn suggestion(text: &str) -> Option<String> {
    let text = text.trim();
    if text.is_empty()
        || text.chars().count() > 280
        || text.contains(['\r', '\n', '\u{2028}', '\u{2029}'])
        || text.starts_with(['#', '`', '{', '['])
        || text.starts_with("- ")
        || text.starts_with("* ")
        || text.chars().any(|ch| ch.is_control())
    {
        return None;
    }
    Some(text.to_owned())
}
