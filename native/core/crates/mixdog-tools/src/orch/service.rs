//! `setup`, `media` and `tidy`: model-facing front ends of services that own their own state and
//! access rules (settings actor, media jobs, formatter engines). The tool carries the exact
//! definition and cancellation; the service validates its actions, applies the caller-scope
//! rules (interactive callers only for `setup` writes, approvals never remembered) and answers.

use std::sync::Arc;

use async_trait::async_trait;
use mixdog_core_api::domain::common::AbsPath;
use mixdog_core_api::domain::tool::CallOptions;
use mixdog_core_api::domain::tool::SurfaceKind;
use mixdog_core_api::domain::tool::Tool;
use mixdog_core_api::domain::tool::ToolContext;
use mixdog_core_api::domain::tool::ToolOutcome;
use mixdog_core_api::domain::tool::ToolOutput;
use mixdog_core_api::domain::tool::ToolPart;
use mixdog_core_api::domain::tool::ToolSpec;
use mixdog_protocol::JsonValue;
use mixdog_protocol::ThreadId;
use tokio_util::sync::CancellationToken;

use super::util::PortError;
use super::util::cancelled;
use super::util::spec_from_def;

/// The calling turn's approval gate and the tool call asking (Node `callerCtx.toolApprovalHook`,
/// `toolCallId`).
#[derive(Clone)]
pub struct CallApprovals {
    pub gate: Arc<dyn mixdog_core_api::domain::approval::ApprovalGate>,
    pub call_id: mixdog_protocol::ToolCallId,
}

tokio::task_local! {
    /// Set around a service call made by a turn's tool: an action that must ask a person (the
    /// setup tool's connector widening) raises its card through it.
    static CALL_APPROVALS: CallApprovals;
}

/// The approval gate of the tool call this task serves; `None` outside one (a caller with no
/// approval hook).
pub fn call_approvals() -> Option<CallApprovals> {
    CALL_APPROVALS.try_with(Clone::clone).ok()
}

/// Runs `work` as the service call of a tool call that asks through `approvals`.
pub async fn with_call_approvals<F: std::future::Future>(approvals: CallApprovals, work: F) -> F::Output {
    CALL_APPROVALS.scope(approvals, work).await
}

/// One call into a tool service.
pub struct ServiceCall<'a> {
    pub thread: &'a ThreadId,
    pub surface: SurfaceKind,
    pub cwd: &'a AbsPath,
    pub args: &'a JsonValue,
    pub cancel: &'a CancellationToken,
}

#[async_trait]
pub trait ToolService: Send + Sync {
    /// A service that arbitrates cancellation against an irreversible commit must return
    /// its own outcome; a wrapper must not race that outcome against the same token.
    fn settles_cancellation(&self, _args: &JsonValue) -> bool {
        false
    }

    /// The reply parts; a refusal or failure is a typed [`PortError`] with the existing text.
    async fn call(&self, call: ServiceCall<'_>) -> Result<Vec<ToolPart>, PortError>;

    /// [`Self::call`] as the turn's tool answers, for a service that reads the call's options or answers more than parts.
    async fn answer(&self, call: ServiceCall<'_>, _options: &CallOptions) -> Result<ToolOutput, PortError> {
        Ok(ToolOutput { parts: self.call(call).await?, ..ToolOutput::default() })
    }
}

pub struct ServiceTool {
    spec: ToolSpec,
    service: Arc<dyn ToolService>,
}

impl ServiceTool {
    pub fn setup(service: Arc<dyn ToolService>) -> Self {
        Self { spec: spec_from_def(include_str!("defs/setup.json"), false, &["setup"]), service }
    }

    /// Media jobs run in the background; several calls may overlap.
    pub fn media(service: Arc<dyn ToolService>) -> Self {
        Self { spec: spec_from_def(include_str!("defs/media.json"), true, &[]), service }
    }

    pub fn tidy(service: Arc<dyn ToolService>) -> Self {
        Self { spec: spec_from_def(include_str!("defs/tidy.json"), false, &["tidy"]), service }
    }

    /// Standing user memory; it writes, so it runs apart from other calls.
    pub fn memory(service: Arc<dyn ToolService>) -> Self {
        Self { spec: spec_from_def(include_str!("defs/memory.json"), false, &[]), service }
    }

    /// Stored session history; read-only, so calls may overlap (`readOnlyHint`).
    pub fn recall(service: Arc<dyn ToolService>) -> Self {
        Self { spec: spec_from_def(include_str!("defs/recall.json"), true, &[]), service }
    }
}

/// Whether a `memory` call may change the stored entries: every op but `list`; an op it does not know counts as a change.
pub fn memory_call_mutates(args: &JsonValue) -> bool {
    args.get("op").and_then(JsonValue::as_str) != Some("list")
}

/// Whether a `tidy` call may change something: `check` and `fix` replace the last run `results` pages (`fix` with `apply`
/// writes files too) and `install` downloads engines; `scan`, `rules` and `results` only report.
pub fn tidy_call_mutates(args: &JsonValue) -> bool {
    !matches!(args.get("action").and_then(JsonValue::as_str), Some("scan" | "rules" | "results"))
}

/// Whether a `media` call may change something: `generate` starts a job, `cancel` stops one, the gallery actions delete
/// assets or change boards, and a `status` given a `path` copies the finished asset there; `list`, `price`, `jobs`,
/// `assets`, `boards`, `dreamina` and a `status` without one only report.
pub fn media_call_mutates(args: &JsonValue) -> bool {
    match args.get("action").and_then(JsonValue::as_str) {
        Some("list" | "price" | "jobs" | "assets" | "boards" | "dreamina") => false,
        Some("status") => args.get("path").is_some_and(|path| !path.is_null()),
        _ => true,
    }
}

#[allow(clippy::result_large_err, reason = "Preserve the canonical structured ToolError and ToolOutcome contract without per-error boxing.")]
fn reject_unknown_fields(args: &JsonValue, schema: &JsonValue, tool: &str) -> Result<(), mixdog_core_api::domain::tool::ToolError> {
    if schema.get("additionalProperties") != Some(&JsonValue::Bool(false)) {
        return Ok(());
    }
    let Some(object) = args.as_object() else {
        return Err(super::util::invalid(tool, format!("{tool} arguments must be an object")));
    };
    let properties = schema.get("properties").and_then(JsonValue::as_object);
    let extras: Vec<&str> = object.keys().map(String::as_str).filter(|key| !properties.is_some_and(|props| props.contains_key(*key))).collect();
    if !extras.is_empty() {
        return Err(super::util::invalid(tool, format!("{tool} does not accept field(s): {}", extras.join(", "))));
    }
    Ok(())
}

#[async_trait]
impl Tool for ServiceTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    async fn call(&self, ctx: &ToolContext, args: JsonValue) -> ToolOutcome {
        if self.spec.name == "setup" {
            super::setup_input::validate(&args, &self.spec.input_schema)?;
        } else {
            reject_unknown_fields(&args, &self.spec.input_schema, &self.spec.name)?;
        }
        let call = ServiceCall { thread: &ctx.thread_id, surface: ctx.surface, cwd: &ctx.cwd, args: &args, cancel: &ctx.cancel };
        let work = with_call_approvals(CallApprovals { gate: ctx.approvals.clone(), call_id: ctx.call_id.clone() }, self.service.answer(call, &ctx.options));
        let output = if self.service.settles_cancellation(&args) {
            work.await?
        } else {
            tokio::select! {
                biased;
                _ = ctx.cancel.cancelled() => return Err(cancelled()),
                r = work => r?,
            }
        };
        Ok(output)
    }
}
