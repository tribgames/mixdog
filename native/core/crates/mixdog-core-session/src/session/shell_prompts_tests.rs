//! `shell/prompt/*` over a real command that asks, from a PC and from a phone.

use std::time::Duration;

use mixdog_core_api::call::CallContext;
use mixdog_core_api::domain::common::AbsPath;
use mixdog_core_api::domain::mock::MockApprovalGate;
use mixdog_core_api::domain::mock::MockFileService;
use mixdog_core_api::domain::mock::MockProgress;
use mixdog_core_api::domain::process::ProcessManager;
use mixdog_core_api::domain::tool::SurfaceKind;
use mixdog_core_api::domain::tool::Tool;
use mixdog_core_api::domain::tool::ToolContext;
use mixdog_core_api::domain::tool::ToolIo;
use mixdog_core_api::domain::tool::ToolOutcome;
use mixdog_core_api::domain::tool::ToolPart;
use mixdog_protocol::ToolCallId;
use mixdog_protocol::TurnId;
use mixdog_tools::exec::ExecConfig;
use mixdog_tools::exec::ExecRuntime;
use mixdog_tools::exec::FixedShell;
use mixdog_tools::exec::IoLanes;
use mixdog_tools::exec::OsPromptElevation;
use mixdog_tools::exec::ShellTool;
use mixdog_tools::exec::WakeHub;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::*;

const LIMIT: Duration = Duration::from_secs(60);

struct NoStrips;

impl mixdog_spawn::tasks::TaskPublisher for NoStrips {
    fn thread_updated(&self, _: &str, _: &mixdog_spawn::tasks::ShellJobsState) {}
    fn host_updated(&self, _: &mixdog_spawn::tasks::HostShellJobs) {}
    fn schedule_expiry(&self, _: u64) {}
}

struct AnySyntax;

#[async_trait]
impl mixdog_tools::exec::ScriptSyntax for AnySyntax {
    async fn compiles_as_commonjs(&self, _: &ThreadId, _: &str) -> Result<bool, mixdog_core_api::domain::ext::ExtError> {
        Ok(true)
    }
}

struct Asking {
    _dir: tempfile::TempDir,
    runtime: Arc<ExecRuntime>,
    service: ShellPromptService,
    call: tokio::task::JoinHandle<ToolOutcome>,
}

impl Asking {
    async fn prompt(&self) -> ShellPrompt {
        let mut updates = self.runtime.prompt_updates();
        let found = async {
            loop {
                if let Some(prompt) = self.runtime.prompts().0.pop() {
                    return prompt;
                }
                updates.changed().await.unwrap();
            }
        };
        tokio::time::timeout(LIMIT, found).await.expect("the command asked nothing")
    }

    async fn send(&self, method: &'static str, origin: Origin, params: Value) -> Result<Value, CoreError> {
        let connection = ConnectionId(if origin == Origin::Relay { 2 } else { 1 });
        let ctx = CallContext::connection(connection, origin, CancellationToken::new());
        let reply = self.service.call(CoreRequest { method: Method(method), params, op: None, ctx }).await?;
        let Reply::Value(value) = reply else { panic!("a value") };
        Ok(value)
    }

    async fn result(self) -> String {
        match tokio::time::timeout(LIMIT, self.call).await.expect("the command did not end").unwrap() {
            Ok(output) => output.parts.iter().map(|part| if let ToolPart::Text(text) = part { text.as_str() } else { "" }).collect(),
            Err(error) => error.message_for_model,
        }
    }
}

/// `(PowerShell, sh)`: the command that asks, run interactively.
fn asking((powershell, sh): (&str, &str)) -> Asking {
    let tokens = mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let processes: Arc<dyn ProcessManager> = Arc::new(mixdog_spawn::LocalProcessManager::new(tokens.spawn_io, mixdog_spawn::ProcessConfig::default()));
    let runtime = ExecRuntime::new(ExecConfig {
        tasks: Arc::new(mixdog_spawn::tasks::TaskRegistry::new(Arc::new(NoStrips), || 1_700_000_000_000)),
        lanes: IoLanes {
            interactive: tokens.interactive_io,
            durability: tokens.durability_io,
            maintenance: tokens.maintenance_io,
            spawn: tokens.spawn_io,
            pty: tokens.pty_io,
        },
        spill_dir: dir.path().join("spill"),
        data_dir: Some(dir.path().join("data")),
        skill_launcher_dir: None,
        notifier: None,
        survivors: None,
        wake: WakeHub::new(),
        policy: Arc::new(mixdog_tools::policy::exec::NodeCommandPolicy),
        elevation: Arc::new(OsPromptElevation),
        oem: None,
        skill_runtime: None,
        shell: Arc::new(FixedShell(if cfg!(windows) { "powershell.exe" } else { "/bin/bash" }.into())),
        script_syntax: Arc::new(AnySyntax),
        windows: cfg!(windows),
        powershell: cfg!(windows),
        warm_standby: false,
        now_ms: Arc::new(|| 1_700_000_000_000),
    });
    let ctx = ToolContext {
        call_id: ToolCallId::from("c1"),
        thread_id: ThreadId::from("worker"),
        turn_id: TurnId::from("r"),
        tool: "shell".into(),
        cwd: AbsPath::new(dir.path()).unwrap(),
        surface: SurfaceKind::Lead,
        cancel: CancellationToken::new(),
        deadline: None,
        progress: Arc::new(MockProgress::default()),
        io: ToolIo { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io },
        approvals: Arc::new(MockApprovalGate::default()),
        files: Arc::new(MockFileService::default()),
        processes: processes.clone(),
        options: Default::default(),
        review: None,
    };
    let shell = ShellTool::new(runtime.clone());
    let args = json!({ "command": if cfg!(windows) { powershell } else { sh }, "interactive": true });
    let call = tokio::spawn(async move { shell.call(&ctx, args).await });
    let device = |connection: ConnectionId| if connection == ConnectionId(2) { "Phone".to_owned() } else { "PC".to_owned() };
    let service = ShellPromptService::with_devices(Arc::new(ShellControl::new(runtime.clone(), processes)), Arc::new(device));
    Asking { _dir: dir, runtime, service, call }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_phone_answers_an_ordinary_question_and_the_pc_is_told_so() {
    let on = asking(("$a = Read-Host 'Go on? [y/n]'; \"got $a\"", "read -r -p 'Go on? [y/n]: ' a; echo \"got $a\""));
    let id = on.prompt().await.id;
    let answer = json!({ "promptId": id, "text": "y" });
    assert_eq!(on.send(ANSWER, Origin::Relay, answer.clone()).await.unwrap(), json!({ "outcome": "accepted" }));
    assert_eq!(
        on.send(ANSWER, Origin::Local, answer).await.unwrap(),
        json!({ "outcome": "ended", "ended": { "promptId": id, "reason": "answered", "device": "Phone" } })
    );
    assert_eq!(on.send(ACT, Origin::Local, json!({ "promptId": "task-c1:9", "action": "stop" })).await.unwrap(), json!({ "outcome": "gone" }));
    assert!(on.result().await.contains("got y"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_secret_is_taken_from_the_pc_alone_and_never_from_the_core_itself() {
    let on = asking(("$s = Read-Host 'Password' -AsSecureString; \"length $($s.Length)\"", "read -r -s -p 'Password: ' s; echo; echo \"length ${#s}\""));
    let prompt = on.prompt().await;
    let secret = json!({ "promptId": prompt.id, "secret": "hunter2" });
    assert!(matches!(on.send(PROVIDE_SECRET, Origin::Relay, secret.clone()).await, Err(CoreError::PermissionDenied { .. })));
    let CoreError::DomainError { message: Some(message), .. } =
        on.send(ANSWER, Origin::Relay, json!({ "promptId": prompt.id, "text": "hunter2" })).await.unwrap_err()
    else {
        panic!("refused in words")
    };
    assert_eq!(message.to_string(), "This question asks for a secret: enter it on your PC.");
    let inside = CoreRequest { method: Method(PROVIDE_SECRET), params: secret.clone(), op: None, ctx: CallContext::internal("tool") };
    assert!(!format!("{inside:?}").contains("hunter2"));
    assert!(on.service.call(inside).await.is_err(), "no part of the core answers for the user");
    assert_eq!(on.send(PROVIDE_SECRET, Origin::Ssh, secret.clone()).await.unwrap(), json!({ "outcome": "accepted" }));
    let result = on.result().await;
    assert!(result.contains("length 7") && !result.contains("hunter2"), "{result}");
}

/// The person knows better than the wording: the lock on the card sends an ordinary question's answer privately, from the PC alone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_ordinary_question_is_answered_privately_from_the_pc_alone() {
    let on = asking(("$a = Read-Host 'Enter code'; \"length $($a.Length) $a\"", "read -r -p 'Enter code: ' a; echo \"length ${#a} $a\""));
    let prompt = on.prompt().await;
    assert_eq!(prompt.kind, PromptKind::Text);
    let secret = json!({ "promptId": prompt.id, "secret": "hunter2" });
    assert!(matches!(on.send(PROVIDE_SECRET, Origin::Relay, secret.clone()).await, Err(CoreError::PermissionDenied { .. })));
    assert_eq!(on.send(PROVIDE_SECRET, Origin::Local, secret).await.unwrap(), json!({ "outcome": "accepted" }));
    let result = on.result().await;
    assert!(result.contains("length 7 [hidden]") && !result.contains("hunter2"), "{result}");
}

#[test]
fn a_workers_prompt_is_shown_in_its_owners_conversation() {
    let prompt = ShellPrompt {
        id: "task-c1:1".into(),
        task_id: "task-c1".into(),
        owner: ThreadId::from("worker"),
        description: Some("Publish the site".into()),
        command: "./publish.ps1".into(),
        cwd: "C:\\site".into(),
        question: "인증 코드 6자리:".into(),
        reply: None,
        kind: PromptKind::Code,
        certainty: PromptCertainty::Maybe,
        interactive: true,
        can_rerun: false,
        asked_ms: 5,
    };
    assert_eq!(
        serde_json::to_value(shown(prompt, ThreadId::from("lead"))).unwrap(),
        json!({
            "promptId": "task-c1:1", "threadId": "lead", "originThreadId": "worker", "taskId": "task-c1",
            "description": "Publish the site", "command": "./publish.ps1", "cwd": "C:\\site", "question": "인증 코드 6자리:",
            "kind": "code", "certainty": "maybe", "interactive": true, "canRunInteractively": false, "askedAt": 5
        })
    );
}
