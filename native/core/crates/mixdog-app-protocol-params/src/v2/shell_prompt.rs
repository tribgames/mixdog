//! The questions running shell commands ask the user: section `shellPrompts` and the replies to it. Unlike an approval, a prompt
//! lives and ends with its command, whether or not a turn runs, and is gone after a restart of the core.

use mixdog_protocol::ThreadId;
use serde::Deserialize;
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum ShellPromptKind {
    /// The question offers its yes and no itself: the answer is typed as it is given, so one that asks for `yes` is sent `yes`.
    YesNo,
    Text,
    /// A secret, by its wording or because the terminal hides what is typed: `shell/prompt/provideSecret` alone answers it.
    Password,
    /// A secret, as `password`.
    Code,
    /// Any key or Enter goes on: answered with an empty text.
    Key,
}

/// How surely the command asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum ShellPromptCertainty {
    /// Its last line reads as a request, or its terminal hides what is typed.
    Asked,
    /// It may only work on in silence: it was idle for long behind a line that can mean either. Its deadlines do not stand still. It
    /// becomes `asked` under the same `promptId` when its terminal begins to hide what is typed.
    Maybe,
}

/// One question a command waits on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "codegen", ts(optional_fields))]
pub struct ShellPrompt {
    /// Names this one asking: the command's next question has another, and a reply to an old one is refused.
    pub prompt_id: String,
    /// The conversation that shows the card: a sub-agent's command asks in its owner's.
    pub thread_id: ThreadId,
    /// The thread whose agent runs the command, when it is another.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_thread_id: Option<ThreadId>,
    /// The background task id the command has or would get (`thread/backgroundTerminals/output` reads its output).
    pub task_id: String,
    /// What the agent says the command does, in the user's language, when its call said it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub command: String,
    pub cwd: String,
    /// The program's own words, the line its cursor stands on.
    pub question: String,
    /// The last line the program wrote between the previous answer and this question ("wrong password").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply: Option<String>,
    pub kind: ShellPromptKind,
    pub certainty: ShellPromptCertainty,
    /// `false`: an ordinary command found waiting. It takes no answer and is only stopped or, with `canRunInteractively`, run again.
    pub interactive: bool,
    pub can_run_interactively: bool,
    #[cfg_attr(feature = "codegen", ts(type = "number"))]
    pub asked_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum ShellPromptEndReason {
    Answered,
    /// Closed by a person: the command waits on, and its next question is shown.
    Dismissed,
    Stopped,
    RunInteractively,
    /// The command went on or ended by itself.
    Withdrawn,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "codegen", ts(optional_fields))]
pub struct ShellPromptEnded {
    pub prompt_id: String,
    pub reason: ShellPromptEndReason,
    /// The device whose reply ended it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
}

/// The value of section `shellPrompts`: every open prompt of the core, in the order they were asked.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "codegen", ts(optional_fields))]
pub struct ShellPrompts {
    pub prompts: Vec<ShellPrompt>,
    /// The prompt that ended last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_ended: Option<ShellPromptEnded>,
}

/// `shell/prompt/answer`: one line for a prompt that is no secret.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ShellPromptAnswerParams {
    pub prompt_id: String,
    pub text: String,
}

/// `shell/prompt/provideSecret`: the private answer. A `password` or `code` prompt takes no other, and every other `interactive`
/// prompt takes it too (a person may know that a question is one the core did not take for a secret). It goes to the command alone.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ShellPromptProvideSecretParams {
    pub prompt_id: String,
    pub secret: String,
}

/// Neither prints what was typed: a question may ask for a secret the core did not take for one.
impl std::fmt::Debug for ShellPromptAnswerParams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShellPromptAnswerParams").field("prompt_id", &self.prompt_id).field("text", &"<redacted>").finish()
    }
}

impl std::fmt::Debug for ShellPromptProvideSecretParams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShellPromptProvideSecretParams").field("prompt_id", &self.prompt_id).field("secret", &"<redacted>").finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum ShellPromptAction {
    /// Close the card; the command goes on waiting, and a later question of it is shown.
    Dismiss,
    /// End the command.
    Stop,
    /// End an ordinary command and run it again where it can ask.
    RunInteractively,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ShellPromptActParams {
    pub prompt_id: String,
    pub action: ShellPromptAction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum ShellPromptOutcome {
    /// This reply took the prompt.
    Accepted,
    /// It had ended (`ended` says how, and on which device).
    Ended,
    /// No such prompt any more.
    Gone,
}

/// What became of a reply to a prompt.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "codegen", ts(optional_fields))]
pub struct ShellPromptReplyResponse {
    pub outcome: ShellPromptOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<ShellPromptEnded>,
}
