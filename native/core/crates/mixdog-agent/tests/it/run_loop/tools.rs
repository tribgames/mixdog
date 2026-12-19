//! Fake tools.

use super::*;

pub(super) struct Echo(pub(super) ToolSpec);

impl Echo {
    pub(super) fn tool() -> Arc<dyn Tool> {
        Self::named("echo")
    }
    pub(super) fn named(name: &str) -> Arc<dyn Tool> {
        Arc::new(Self(ToolSpec {
            name: name.into(),
            title: None,
            trigger: None,
            public: true,
            aliases: Vec::new(),
            description: name.into(),
            input_schema: json!({"type": "object"}),
            annotations: ToolAnnotations { read_only_hint: Some(true), idempotent_hint: Some(true), ..ToolAnnotations::default() },
            parallel_safe: true,
            exclusive_with: Vec::new(),
        }))
    }
}

#[async_trait]
impl Tool for Echo {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }
    async fn call(&self, _ctx: &ToolContext, args: JsonValue) -> ToolOutcome {
        Ok(ToolOutput { parts: vec![ToolPart::Text(format!("echo:{args}"))], ..ToolOutput::default() })
    }
}

/// `echo` whose result carries `meta.complete`, as `code_graph` marks a partial answer.
pub(super) struct Marked(pub(super) bool, pub(super) bool);

#[async_trait]
impl Tool for Marked {
    fn spec(&self) -> &ToolSpec {
        static SPEC: std::sync::OnceLock<ToolSpec> = std::sync::OnceLock::new();
        SPEC.get_or_init(|| Echo::tool().spec().clone())
    }
    async fn call(&self, _ctx: &ToolContext, _args: JsonValue) -> ToolOutcome {
        Ok(ToolOutput {
            parts: if self.1 {
                vec![ToolPart::Text("body".into()), ToolPart::Document { mime: "application/pdf".into(), data: vec![1] }]
            } else {
                vec![ToolPart::Text("body".into())]
            },
            meta: Some(json!({ "complete": self.0 })),
            ..ToolOutput::default()
        })
    }
}

/// Never finishes on its own; ends when its token is cancelled.
pub(super) struct Hang(pub(super) ToolSpec);

impl Hang {
    pub(super) fn tool() -> Arc<dyn Tool> {
        let Echo(mut spec) = Echo(Echo::tool().spec().clone());
        spec.name = "hang".into();
        Arc::new(Self(spec))
    }
}

#[async_trait]
impl Tool for Hang {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }
    async fn call(&self, ctx: &ToolContext, _args: JsonValue) -> ToolOutcome {
        ctx.cancel.cancelled().await;
        Err(ToolError::new(ToolErrorCode::Cancelled, "Cancelled"))
    }
}

/// Reports `text` as its stage, then holds until the test lets every probe go or the turn's token ends it.
pub(super) struct Probe {
    pub(super) spec: ToolSpec,
    pub(super) reported: tokio::sync::watch::Sender<Vec<String>>,
    pub(super) release: tokio::sync::watch::Receiver<bool>,
}

#[async_trait]
impl Tool for Probe {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }
    async fn call(&self, ctx: &ToolContext, args: JsonValue) -> ToolOutcome {
        let text = args["text"].as_str().unwrap_or_default().to_owned();
        ctx.progress.progress(ToolProgress::Stage(text.clone()));
        self.reported.send_modify(|reported| reported.push(text.clone()));
        let mut release = self.release.clone();
        tokio::select! {
            _ = release.wait_for(|go| *go) => {}
            () = ctx.cancel.cancelled() => {}
        }
        Ok(ToolOutput { parts: vec![ToolPart::Text(format!("probed:{text}"))], ..ToolOutput::default() })
    }
}

pub(super) struct Boom(pub(super) ToolSpec);

impl Boom {
    pub(super) fn tool() -> Arc<dyn Tool> {
        Arc::new(Self(ToolSpec {
            name: "boom".into(),
            title: None,
            trigger: None,
            public: true,
            aliases: Vec::new(),
            description: "Always fails.".into(),
            input_schema: json!({"type": "object"}),
            annotations: ToolAnnotations::default(),
            parallel_safe: true,
            exclusive_with: Vec::new(),
        }))
    }
}

#[async_trait]
impl Tool for Boom {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }
    async fn call(&self, _ctx: &ToolContext, _args: JsonValue) -> ToolOutcome {
        Err(ToolError::new(ToolErrorCode::Io { os_code: None }, "Error: boom"))
    }
}

/// A `shell` that is no read: a streamed run of it waits for every mutation started before it in its turn, and the batch
/// takes that run, so a patch started ahead of the batch has run by the end of the turn.
pub(super) fn shell() -> Arc<dyn Tool> {
    Arc::new(Echo(ToolSpec { name: "shell".into(), annotations: ToolAnnotations::default(), ..Echo::tool().spec().clone() }))
}
