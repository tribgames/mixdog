//! The user's replies to what running commands ask (`shell/prompt/*`) and the `shellPrompts` section they are shown from.

use std::sync::Arc;

use async_trait::async_trait;
use mixdog_app_protocol::v2::shell_prompt as wire;
use mixdog_core_api::CoreError;
use mixdog_core_api::CoreRequest;
use mixdog_core_api::DomainService;
use mixdog_core_api::Reply;
use mixdog_core_api::call::Caller;
use mixdog_core_api::ids::ConnectionId;
use mixdog_core_api::ids::Method;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_api::service::Admit;
use mixdog_core_base::support::decode;
use mixdog_core_base::support::failed;
use mixdog_core_base::support::wrong_method;
use mixdog_protocol::Origin;
use mixdog_tools::exec::EndedPrompt;
use mixdog_tools::exec::PromptEnd;
use mixdog_tools::exec::PromptKind;
use mixdog_tools::exec::PromptOutcome;
use mixdog_tools::exec::PromptRefusal;
use mixdog_tools::exec::PromptReply;
use mixdog_tools::exec::ShellControl;
use mixdog_tools::exec::ShellPrompt;
use mixdog_tools::exec::TypedSecret;
use serde_json::Value;

use super::SessionDirectory;

pub const ANSWER: &str = "shell/prompt/answer";
pub const PROVIDE_SECRET: &str = "shell/prompt/provideSecret";
pub const ACT: &str = "shell/prompt/act";

/// The device a connection's reply is told as.
type DeviceOf = Arc<dyn Fn(ConnectionId) -> String + Send + Sync>;

pub struct ShellPromptService {
    shells: Arc<ShellControl>,
    device: DeviceOf,
}

fn ended(ended: EndedPrompt) -> wire::ShellPromptEnded {
    let reason = match ended.end {
        PromptEnd::Answered => wire::ShellPromptEndReason::Answered,
        PromptEnd::Dismissed => wire::ShellPromptEndReason::Dismissed,
        PromptEnd::Stopped => wire::ShellPromptEndReason::Stopped,
        PromptEnd::RunAgain => wire::ShellPromptEndReason::RunInteractively,
        PromptEnd::Expired => wire::ShellPromptEndReason::Expired,
        PromptEnd::Withdrawn => wire::ShellPromptEndReason::Withdrawn,
    };
    wire::ShellPromptEnded { prompt_id: ended.id, reason, device: ended.by }
}

fn time(ms: u64) -> i64 {
    i64::try_from(ms).unwrap_or(i64::MAX)
}

/// `prompt` as the conversation `surface` shows it.
fn shown(prompt: ShellPrompt, surface: ThreadId) -> wire::ShellPrompt {
    wire::ShellPrompt {
        prompt_id: prompt.id,
        origin_thread_id: (surface != prompt.owner).then_some(prompt.owner),
        thread_id: surface,
        task_id: prompt.task_id,
        command: prompt.command,
        cwd: prompt.cwd,
        question: prompt.question,
        reply: prompt.reply,
        kind: match prompt.kind {
            PromptKind::YesNo => wire::ShellPromptKind::YesNo,
            PromptKind::Text => wire::ShellPromptKind::Text,
            PromptKind::Password => wire::ShellPromptKind::Password,
            PromptKind::Code => wire::ShellPromptKind::Code,
            PromptKind::Key => wire::ShellPromptKind::Key,
        },
        digits: prompt.digits,
        interactive: prompt.interactive,
        can_run_interactively: prompt.can_rerun,
        asked_at: time(prompt.asked_ms),
        expires_at: prompt.expires_ms.map(time),
    }
}

/// The value of section `shellPrompts` now.
pub async fn section(shells: &ShellControl, directory: &SessionDirectory) -> wire::ShellPrompts {
    let (open, last) = shells.runtime().prompts();
    let mut prompts = Vec::with_capacity(open.len());
    for prompt in open {
        let surface = directory.asks_on(&prompt.owner).await;
        prompts.push(shown(prompt, surface));
    }
    wire::ShellPrompts { prompts, last_ended: last.map(ended) }
}

impl SessionDirectory {
    /// The conversation a question of `thread` is shown in, as its approvals are: a sub-agent's in its owner's, a room member's in
    /// the room's.
    pub async fn asks_on(&self, thread: &ThreadId) -> ThreadId {
        let root = super::delegation::approval_surface(thread.as_str(), self, &*self.deps().agent_names).await;
        let shown = root.map_or_else(|| thread.clone(), |root| ThreadId::from(root.session_id.as_str()));
        super::delegation::room_log_surface(shown.as_str()).unwrap_or(shown)
    }
}

impl ShellPromptService {
    pub fn new(shells: Arc<ShellControl>, directory: Arc<SessionDirectory>) -> Self {
        Self::with_devices(shells, Arc::new(move |connection| directory.deps().devices.describe(connection).device))
    }

    fn with_devices(shells: Arc<ShellControl>, device: DeviceOf) -> Self {
        Self { shells, device }
    }

    async fn reply(&self, req: &CoreRequest, id: &str, reply: PromptReply) -> Result<Reply, CoreError> {
        // A person at a client answers: neither the model nor another part of the core does.
        let Caller::Connection(connection) = req.ctx.caller else {
            return Err(CoreError::InvalidParams { path: "caller".into(), expected: "a client connection".into() });
        };
        let outcome = self.shells.reply_to_prompt(id, reply, &(self.device)(connection)).await.map_err(|refusal| {
            failed(
                "shellPrompt",
                match refusal {
                    PromptRefusal::SecretOnly => "This question asks for a secret: enter it on your PC.",
                    PromptRefusal::NotSecret => "This question does not ask for a secret.",
                    PromptRefusal::NotOffered => "This command does not take that reply.",
                    PromptRefusal::BadAnswer => "The answer must be one line of at most 4096 characters.",
                },
            )
        })?;
        let (outcome, how) = match outcome {
            PromptOutcome::Accepted => (wire::ShellPromptOutcome::Accepted, None),
            PromptOutcome::Ended(how) => (wire::ShellPromptOutcome::Ended, Some(ended(how))),
            PromptOutcome::Gone => (wire::ShellPromptOutcome::Gone, None),
        };
        Ok(Reply::Value(serde_json::to_value(wire::ShellPromptReplyResponse { outcome, ended: how }).expect("protocol types serialize")))
    }
}

#[async_trait]
impl DomainService for ShellPromptService {
    fn methods(&self) -> &'static [&'static str] {
        &[ANSWER, PROVIDE_SECRET, ACT]
    }

    async fn call(&self, req: CoreRequest) -> Result<Reply, CoreError> {
        match req.method.as_str() {
            ANSWER => {
                let params: wire::ShellPromptAnswerParams = decode(&req)?;
                self.reply(&req, &params.prompt_id, PromptReply::Text(TypedSecret(params.text))).await
            }
            PROVIDE_SECRET => {
                if req.ctx.origin == Origin::Relay {
                    return Err(CoreError::PermissionDenied { method: PROVIDE_SECRET.into(), origin: req.ctx.origin });
                }
                let params: wire::ShellPromptProvideSecretParams = decode(&req)?;
                self.reply(&req, &params.prompt_id, PromptReply::Secret(TypedSecret(params.secret))).await
            }
            ACT => {
                let params: wire::ShellPromptActParams = decode(&req)?;
                let reply = match params.action {
                    wire::ShellPromptAction::Dismiss => PromptReply::Dismiss,
                    wire::ShellPromptAction::Stop => PromptReply::Stop,
                    wire::ShellPromptAction::RunInteractively => PromptReply::RunInteractively,
                };
                self.reply(&req, &params.prompt_id, reply).await
            }
            other => Err(wrong_method("shell prompts", other)),
        }
    }

    fn notify(&self, _: Method, _: Value, _: ConnectionId) -> Admit {
        Admit::Accepted
    }
}

#[cfg(test)]
#[path = "shell_prompts_tests.rs"]
mod tests;
