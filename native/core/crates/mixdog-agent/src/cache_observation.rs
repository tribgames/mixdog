//! Evidence for the Anthropic cache diagnostic, not cache admission or billing.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};

use mixdog_core_api::domain::cache_tail::{Admission, Claim, ColdRequest, Counters, Permit, Resolution, TailGate, TailGateHandle, Unreduced, Verdict};
use mixdog_core_api::domain::provider::Usage;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::prefix_guard::Snapshot;

pub(crate) fn is_anthropic(provider: &str) -> bool {
    matches!(provider, "anthropic" | "anthropic-oauth")
}

/// A pressure reading needs the whole prompt, not a lower bound made of the fields that arrived.
pub(crate) fn has_prompt(usage: &Usage) -> bool {
    let cache = Counters::of_usage(usage);
    usage.raw.as_ref().and_then(|raw| raw.get("input_tokens")).and_then(serde_json::Value::as_u64).is_some() && cache.read.is_some() && cache.created.is_some()
}

#[derive(Clone, Debug)]
pub(crate) struct Observation {
    at: i64,
    ttl_ms: i64,
    route: String,
    prefix: String,
    message_count: usize,
    messages: String,
    read: u64,
    written: u64,
}

impl Observation {
    pub fn read(value: &Value) -> Option<Self> {
        Some(Self {
            at: value.get("at")?.as_i64()?,
            ttl_ms: value.get("ttlMs")?.as_i64()?,
            route: value.get("route")?.as_str()?.into(),
            prefix: value.get("prefix")?.as_str()?.into(),
            message_count: usize::try_from(value.get("messageCount")?.as_u64()?).ok()?,
            messages: value.get("messages")?.as_str()?.into(),
            read: value.get("read")?.as_u64()?,
            written: value.get("written")?.as_u64()?,
        })
    }

    pub fn saved(&self) -> Value {
        json!({
            "at": self.at, "ttlMs": self.ttl_ms, "route": self.route, "prefix": self.prefix,
            "messageCount": self.message_count, "messages": self.messages,
            "read": self.read, "written": self.written,
        })
    }
}

pub(crate) struct Request<'a> {
    pub dispatched_at: i64,
    pub ttl_ms: Option<i64>,
    pub wire: &'a str,
    pub serving_model: &'a str,
    pub account: Option<&'a str>,
    pub admitted_route: Option<&'a str>,
    pub changed_intentionally: bool,
    pub prefix: Option<&'a Snapshot>,
    pub wire_prefix: Option<&'a Value>,
}

pub(crate) struct Miss {
    pub read: u64,
    pub previous_prefix: u64,
    pub idle_ms: i64,
}

fn message_digest(hashes: &[String]) -> String {
    let mut hash = Sha256::new();
    for message in hashes {
        hash.update(message.as_bytes());
        hash.update([0]);
    }
    format!("{:x}", hash.finalize())
}

fn route(wire: &str, model: &str, account: Option<&str>, admitted: Option<&str>) -> String {
    let parts = json!([wire, model, account, admitted]);
    format!("{:x}", Sha256::digest(parts.to_string().as_bytes()))
}

fn request_prefix(prefix: &Snapshot, wire: Option<&Value>) -> String {
    let system_markers: Vec<&str> = wire
        .and_then(|wire| wire.get("markers"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|marker| marker.starts_with('s'))
        .collect();
    let field = |name| wire.and_then(|wire| wire.get(name));
    let parts = json!([prefix.request_prefix_hash, field("tools"), field("system"), field("params"), field("toolChoice"), system_markers]);
    format!("{:x}", Sha256::digest(parts.to_string().as_bytes()))
}

/// An unreported field cannot renew the observation. A mismatched or expired scope retires it,
/// even when the current reply has no replacement counters.
pub(crate) fn settle(previous: &mut Option<Observation>, request: Request<'_>, counters: Counters) -> Option<Miss> {
    let account = request.account.filter(|id| !id.is_empty());
    let Some((prefix, ttl)) = request.prefix.zip(request.ttl_ms).filter(|(_, ttl)| *ttl > 0 && (account.is_some() || request.admitted_route.is_some())) else {
        *previous = None;
        return None;
    };
    let route = route(request.wire, request.serving_model, account, request.admitted_route);
    let request_prefix = request_prefix(prefix, request.wire_prefix);
    let miss = previous.take().and_then(|old| {
        let idle = request.dispatched_at.saturating_sub(old.at);
        if request.changed_intentionally
            || idle < 0
            || idle >= ttl
            || old.ttl_ms != ttl
            || old.route != route
            || old.prefix != request_prefix
            || !prefix.message_hashes.get(..old.message_count).is_some_and(|head| message_digest(head) == old.messages)
        {
            return None;
        }
        let baseline = old.read.saturating_add(old.written);
        *previous = Some(old);
        let read = counters.read?;
        mixdog_ai::providers::anthropic::prefix_trace::read_short_of(read, baseline).then_some(Miss { read, previous_prefix: baseline, idle_ms: idle })
    });
    if let (Some(read), Some(written)) = (counters.read, counters.created) {
        *previous = Some(Observation {
            at: request.dispatched_at,
            ttl_ms: ttl,
            route,
            prefix: request_prefix,
            message_count: prefix.message_hashes.len(),
            messages: message_digest(&prefix.message_hashes),
            read,
            written,
        });
    }
    miss
}

/// The owner already knows the actual endpoint, credential scope and conservative dispatch time.
/// Observe its permit without changing admission, settlement or the book.
#[derive(Clone, Default)]
pub(crate) struct Dispatches(Arc<Mutex<Option<Dispatch>>>);

#[derive(Clone)]
pub(crate) struct Dispatch {
    pub route: String,
    pub at: i64,
    pub ttl_ms: i64,
}

impl Dispatches {
    pub fn latest(&self) -> Option<Dispatch> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub fn observe(&self, gate: TailGateHandle) -> TailGateHandle {
        TailGateHandle(Arc::new(Observe { gate: gate.0, dispatches: self.clone() }))
    }
}

struct Observe {
    gate: Arc<dyn TailGate>,
    dispatches: Dispatches,
}

impl TailGate for Observe {
    fn admit<'a>(&'a self, admission: Admission<'a>) -> Pin<Box<dyn Future<Output = Verdict> + Send + 'a>> {
        Box::pin(async move {
            let verdict = self.gate.admit(admission).await;
            if let Verdict::Send(permit) = &verdict
                && let Some(tail) = permit.manifest.tail_marker()
            {
                *self.dispatches.0.lock().unwrap_or_else(PoisonError::into_inner) =
                    Some(Dispatch { route: format!("{:x}", Sha256::digest(permit.route.0.as_bytes())), at: permit.dispatched_at, ttl_ms: tail.ttl_ms as i64 });
            }
            verdict
        })
    }

    fn settle(&self, permit: &Permit, counters: Option<Counters>) {
        self.gate.settle(permit, counters);
    }

    fn claim(&self, request: ColdRequest) -> Claim {
        self.gate.claim(request)
    }

    fn resolve(&self, ticket: u64, resolution: Resolution) -> Option<Unreduced> {
        self.gate.resolve(ticket, resolution)
    }

    fn rebuilt(&self) -> u64 {
        self.gate.rebuilt()
    }

    fn snapshot(&self) -> Option<Value> {
        self.gate.snapshot()
    }

    fn generation(&self) -> u64 {
        self.gate.generation()
    }

    fn wait_for(&self, ticket: u64) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        self.gate.wait_for(ticket)
    }
}
