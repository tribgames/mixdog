use std::sync::Arc;

use async_trait::async_trait;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_ports::ports::threads::{Section, ThreadState};
use mixdog_rt::TaskClass;
use mixdog_services::voice::{ProgressHint, ProgressHints};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

/// Hints queued while a publish is in flight; the install throttles them to two a second.
const QUEUE: usize = 8;

pub struct ThreadProgressHints {
    threads: Arc<dyn ThreadState>,
}

impl ThreadProgressHints {
    pub fn new(threads: Arc<dyn ThreadState>) -> Self {
        Self { threads }
    }
}

impl ProgressHints for ThreadProgressHints {
    fn hint_for(&self, thread: &ThreadId) -> Arc<dyn ProgressHint> {
        let (tx, rx) = mpsc::channel(QUEUE);
        mixdog_rt::spawn("voice-progress-hint", TaskClass::Work, publish(self.threads.clone(), thread.clone(), rx));
        Arc::new(ThreadHint { tx })
    }
}

enum Message {
    Show(Value),
    Clear(oneshot::Sender<()>),
}

struct ThreadHint {
    tx: mpsc::Sender<Message>,
}

/// `{ text, tone, percent? }`, the shape of the client's sticky hint (`notice-surface.mjs`).
fn hint_value(text: String, percent: Option<u8>) -> Value {
    let mut hint = json!({ "text": text, "tone": "info" });
    if let Some(percent) = percent {
        hint["percent"] = json!(percent);
    }
    hint
}

#[async_trait]
impl ProgressHint for ThreadHint {
    fn show(&self, text: String, percent: Option<u8>) {
        // A full queue means a publish is stalled; the next hint (500 ms on) replaces this one.
        let _ = self.tx.try_send(Message::Show(hint_value(text, percent)));
    }

    async fn clear(&self) {
        let (ack, done) = oneshot::channel();
        if self.tx.send(Message::Clear(ack)).await.is_ok() {
            let _ = done.await;
        }
    }
}

async fn publish(threads: Arc<dyn ThreadState>, thread: ThreadId, mut rx: mpsc::Receiver<Message>) {
    let mut shown: Option<Value> = None;
    while let Some(message) = rx.recv().await {
        let (hint, ack) = match message {
            Message::Show(hint) => (Some(hint), None),
            Message::Clear(ack) => (None, Some(ack)),
        };
        if hint != shown {
            // A thread that is gone has no line to show it on.
            let _ = threads.publish(&thread, Section::ProgressHint(hint.clone())).await;
            shown = hint;
        }
        if let Some(ack) = ack {
            let _ = ack.send(());
        }
    }
}
