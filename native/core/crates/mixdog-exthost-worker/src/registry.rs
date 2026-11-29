//! The methods a worker serves.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use serde_json::Value;

use crate::ctx::CallCtx;
use crate::error::CodedError;

pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// What a handler answers: the call's value, and whether this worker now holds state for the call's thread (the pool then keeps
/// sending that thread's calls here).
#[derive(Debug, PartialEq)]
pub struct Outcome {
    pub value: Value,
    pub pin: bool,
}

impl Outcome {
    pub fn value(value: Value) -> Self {
        Self { value, pin: false }
    }

    pub fn pinned(value: Value) -> Self {
        Self { value, pin: true }
    }
}

pub type HandlerResult = Result<Outcome, CodedError>;
pub(crate) type Handler = Arc<dyn Fn(CallCtx) -> BoxFuture<HandlerResult> + Send + Sync>;
pub(crate) type ExitHook = Box<dyn Fn() -> BoxFuture<()> + Send + Sync>;
pub(crate) type ReleaseHook = Box<dyn Fn(String) -> BoxFuture<()> + Send + Sync>;

#[derive(Default)]
pub struct Registry {
    handlers: BTreeMap<String, Handler>,
    on_exit: Vec<ExitHook>,
    on_release: Vec<ReleaseHook>,
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Serves `name` with an async handler. The handler runs as its own task; a panic in it ends the worker.
    pub fn register<F, Fut>(&mut self, name: &str, handler: F)
    where
        F: Fn(CallCtx) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = HandlerResult> + Send + 'static,
    {
        self.handlers.insert(name.to_owned(), Arc::new(move |ctx| -> BoxFuture<HandlerResult> { Box::pin(handler(ctx)) }));
    }

    /// Serves `name` with CPU-bound code. It runs on its own thread, so the frame loop keeps reading (a cancel, a bye) while it
    /// works, and it polls `ctx.cancel` to stop early; one that never looks keeps its thread until the process ends. A panic in
    /// it ends the worker.
    pub fn register_blocking<F>(&mut self, name: &str, handler: F)
    where
        F: Fn(CallCtx) -> HandlerResult + Send + Sync + 'static,
    {
        let handler = Arc::new(handler);
        self.register(name, move |ctx| {
            let handler = handler.clone();
            async move {
                let (done, answer) = tokio::sync::oneshot::channel();
                let spawned = std::thread::Builder::new().name("ext-worker-blocking".to_owned()).spawn(move || {
                    let _ = done.send((*handler)(ctx));
                });
                if let Err(error) = spawned {
                    return Err(CodedError::failed(format!("cannot start a thread: {error}")));
                }
                answer.await.unwrap_or_else(|_| Err(CodedError::failed("the handler's thread ended without an answer")))
            }
        });
    }

    /// Runs when the worker leaves (a bye, the end of the pipe, a protocol error), and is awaited before the process exits: the
    /// place for a handler's state to give back what it owns (the office applications of its sessions). The hooks run in the
    /// order they were added.
    pub fn on_exit<F, Fut>(&mut self, hook: F)
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        self.on_exit.push(Box::new(move || -> BoxFuture<()> { Box::pin(hook()) }));
    }

    /// Runs when the pool reports a thread's session unloaded or was deleted: handlers drop any state they kept for that thread.
    pub fn on_release<F, Fut>(&mut self, hook: F)
    where
        F: Fn(String) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        self.on_release.push(Box::new(move |thread| -> BoxFuture<()> { Box::pin(hook(thread)) }));
    }

    /// The names served, sorted.
    pub fn methods(&self) -> Vec<&str> {
        self.handlers.keys().map(String::as_str).collect()
    }

    pub(crate) fn handler(&self, name: &str) -> Option<Handler> {
        self.handlers.get(name).cloned()
    }

    pub(crate) async fn run_exit_hook(&self) {
        for hook in &self.on_exit {
            hook().await;
        }
    }

    pub(crate) async fn run_release_hooks(&self, thread: &str) {
        for hook in &self.on_release {
            hook(thread.to_owned()).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_what_was_registered_sorted() {
        let mut registry = Registry::new();
        registry.register("b", |_| async { Ok(Outcome::value(Value::Null)) });
        registry.register_blocking("a", |_| Ok(Outcome::pinned(Value::Null)));
        assert_eq!(registry.methods(), vec!["a", "b"]);
        assert!(registry.handler("a").is_some());
        assert!(registry.handler("c").is_none());
    }
}
