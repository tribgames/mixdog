//! Commands that ask the user, with real programs in a real pseudo-console. What only a Unix terminal does is in
//! [`super::interactive_unix`].

#![cfg_attr(unix, allow(dead_code, unused_imports, reason = "the tests here drive PowerShell; those of a Unix terminal use a part of the harness"))]

use std::time::Duration;

use super::*;
use crate::exec::EndedPrompt;
use crate::exec::PromptCertainty;
use crate::exec::PromptEnd;
use crate::exec::PromptKind;
use crate::exec::PromptOutcome;
use crate::exec::PromptRefusal;
use crate::exec::PromptReply;
use crate::exec::ShellPrompt;
use crate::exec::TypedSecret;

const LIMIT: Duration = Duration::from_secs(60);

pub(super) struct Asking {
    pub(super) rig: Rig,
    runtime: Arc<ExecRuntime>,
    clock: Arc<std::sync::atomic::AtomicU64>,
    told: Arc<Told>,
}

/// The completions the owner was sent, whole.
#[derive(Default)]
struct Told(std::sync::Mutex<Vec<String>>, tokio::sync::Notify);

#[async_trait]
impl TaskNotifier for Told {
    async fn finished(&self, _: &ThreadId, _: &str, task_id: &str, status: &str, notification: String) -> bool {
        self.0.lock().unwrap().push(format!("{task_id} {status}\n{notification}"));
        self.1.notify_one();
        true
    }
}

pub(super) fn asking() -> Asking {
    let mut rig = rig();
    let manager = mixdog_spawn::LocalProcessManager::new(rig.tokens.spawn_io, mixdog_spawn::ProcessConfig::default());
    rig.manager = Arc::new(manager.clone());
    let clock = Arc::new(std::sync::atomic::AtomicU64::new(golden_ms()));
    let told = Arc::new(Told::default());
    let mut config = rig.runtime.config.clone_for_test();
    config.windows = cfg!(windows);
    config.powershell = cfg!(windows);
    config.shell = Arc::new(FixedShell(if cfg!(windows) { "powershell.exe" } else { "/bin/bash" }.into()));
    config.survivors = Some(Arc::new(mixdog_spawn::survivors::ProcessSurvivors::new(manager)));
    config.notifier = Some(told.clone());
    let now = clock.clone();
    config.now_ms = Arc::new(move || now.load(std::sync::atomic::Ordering::SeqCst));
    let runtime = ExecRuntime::new(config);
    Asking { rig, runtime, clock, told }
}

impl Asking {
    /// Runs `command` as the model's interactive call `call`.
    fn run(&self, call: &str, args: JsonValue) -> tokio::task::JoinHandle<ToolOutcome> {
        let (shell, ctx) = (ShellTool::new(self.runtime.clone()), ctx(&self.rig, call));
        tokio::spawn(async move { shell.call(&ctx, args).await })
    }

    pub(super) fn ask(&self, call: &str, command: &str) -> tokio::task::JoinHandle<ToolOutcome> {
        self.run(call, serde_json::json!({ "command": command, "interactive": true }))
    }

    /// What `find` picks of the open prompts and the one that ended last, once it is there.
    pub(super) async fn seen<T>(&self, missing: &str, find: impl Fn(Vec<ShellPrompt>, Option<EndedPrompt>) -> Option<T>) -> T {
        let mut updates = self.runtime.prompt_updates();
        let found = async {
            loop {
                let (open, ended) = self.runtime.prompts();
                if let Some(found) = find(open, ended) {
                    return found;
                }
                updates.changed().await.unwrap();
            }
        };
        tokio::time::timeout(LIMIT, found).await.expect(missing)
    }

    /// The prompt open next that is not `last`.
    pub(super) async fn prompt(&self, last: &str) -> ShellPrompt {
        self.seen("the command asked nothing", |open, _| open.into_iter().find(|prompt| prompt.id != last)).await
    }

    async fn ended(&self, id: &str) -> EndedPrompt {
        self.seen("the prompt did not end", |_, ended| ended.filter(|ended| ended.id == id)).await
    }

    pub(super) async fn reply(&self, id: &str, reply: PromptReply) -> Result<PromptOutcome, PromptRefusal> {
        self.runtime.reply_to_prompt(&self.rig.manager, id, reply, "PC").await
    }

    async fn completion(&self, task: &str) -> String {
        self.told_of(&format!("{task} ")).await
    }

    /// The first the owner was told whose execution id starts so.
    async fn told_of(&self, id: &str) -> String {
        let found = async {
            loop {
                if let Some(told) = self.told.0.lock().unwrap().iter().find(|told| told.starts_with(id)).cloned() {
                    return told;
                }
                self.told.1.notified().await;
            }
        };
        tokio::time::timeout(LIMIT, found).await.expect("the owner was not told")
    }

    /// `task` handed `text` on: what it wrote before that stands on its screen.
    pub(super) async fn wrote(&self, task: &str, text: &str) {
        let found = async {
            while !self.runtime.get_by_id(task).is_some_and(|job| job.viewer_tail_lines(5, 1000).contains(text)) {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        tokio::time::timeout(LIMIT, found).await.expect("the command did not write");
    }

    fn script(&self, name: &str, text: &str) -> String {
        let path = self.rig.dir.path().join(name);
        std::fs::write(&path, text).unwrap();
        path.to_string_lossy().into_owned()
    }

    /// The text of every file under the rig's folder.
    pub(super) fn on_disk(&self) -> String {
        walk(self.rig.dir.path()).into_iter().map(|file| String::from_utf8_lossy(&std::fs::read(file).unwrap()).into_owned()).collect()
    }
}

pub(super) fn text(answer: &str) -> PromptReply {
    PromptReply::Text(TypedSecret(answer.to_owned()))
}

pub(super) fn secret(answer: &str) -> PromptReply {
    PromptReply::Secret(TypedSecret(answer.to_owned()))
}

pub(super) async fn result(call: tokio::task::JoinHandle<ToolOutcome>) -> String {
    body(tokio::time::timeout(LIMIT, call).await.expect("the command did not end").unwrap())
}

/// Lets `by` pass at once: whoever sleeps through it without standing still is done. What the last event woke runs first, so it
/// has seen the event when its time goes on.
pub(super) async fn pass(by: Duration) {
    tokio::task::yield_now().await;
    tokio::time::pause();
    tokio::time::advance(by).await;
    tokio::time::resume();
}

/// Holds a command where it says [`Self::wait`] until the test lets it go on.
#[cfg(windows)]
struct Gate(std::net::TcpListener);

#[cfg(windows)]
impl Gate {
    fn new() -> Self {
        Self(std::net::TcpListener::bind("127.0.0.1:0").unwrap())
    }

    fn wait(&self) -> String {
        format!("[void][Net.Sockets.TcpClient]::new('127.0.0.1', {}).GetStream().ReadByte()", self.0.local_addr().unwrap().port())
    }

    async fn open(self) {
        let open = move || std::io::Write::write_all(&mut self.0.accept().unwrap().0, b"x").unwrap();
        tokio::time::timeout(LIMIT, tokio::task::spawn_blocking(open)).await.expect("the command came to no gate").unwrap();
    }
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_yes_no_question_is_answered_and_the_exit_code_is_the_programs() {
    let on = asking();
    let command = "$a = Read-Host '보관함으로 옮길까요? [y/n]'; \"답: $a\"; exit 3";
    let call = on.run("y1", serde_json::json!({ "command": command, "description": "파일 보관", "interactive": true }));
    let prompt = on.prompt("").await;
    assert_eq!((prompt.kind, prompt.question.as_str(), prompt.interactive), (PromptKind::YesNo, "보관함으로 옮길까요? [y/n]:", true));
    assert_eq!((prompt.certainty, prompt.description.as_deref()), (PromptCertainty::Asked, Some("파일 보관")));
    assert_eq!((prompt.task_id.as_str(), prompt.owner.as_str(), prompt.can_rerun), ("task-y1", "t", false));
    let waiting = on.runtime.get_by_id("task-y1").unwrap().render(false, None);
    assert!(waiting.contains("input: waiting for the user"), "{waiting}");
    assert_eq!(on.reply(&prompt.id, text("y\nrm")).await, Err(PromptRefusal::BadAnswer));
    assert_eq!(on.reply(&prompt.id, text("y")).await, Ok(PromptOutcome::Accepted));
    let result = result(call).await;
    assert!(result.contains("답: y") && result.contains("[exit code: 3]") && result.contains("[input: answered by the user]"), "{result}");
    assert!(!result.contains('\u{1b}'), "{result:?}");
}

/// What the person gave goes in as it is, whatever words the question offers.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_answer_is_typed_as_it_was_given() {
    let on = asking();
    let call = on.ask("g1", "$a = Read-Host 'Overwrite? (yes/no)'; \"got <$a>\"");
    let prompt = on.prompt("").await;
    assert_eq!(prompt.kind, PromptKind::YesNo);
    on.reply(&prompt.id, text("y")).await.unwrap();
    let shown = result(call).await;
    assert!(shown.contains("got <y>"), "{shown}");
}

/// Whatever a question says, a person may answer it privately: the answer is then kept as a password is.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_private_answer_to_an_ordinary_question_reaches_no_store() {
    let on = asking();
    let call = on.ask("v1", "$a = Read-Host 'Enter code'; \"$('x' * 196)$a\"; \"length $($a.Length)\"; Read-Host 'Next?'");
    let prompt = on.prompt("").await;
    assert_eq!(prompt.kind, PromptKind::Text);
    assert_eq!(on.reply(&prompt.id, secret("hunter2")).await, Ok(PromptOutcome::Accepted));
    let next = on.prompt(&prompt.id).await;
    on.reply(&next.id, text("")).await.unwrap();
    let shown = result(call).await;
    assert!(shown.contains("length 7") && shown.contains(&format!("{}[hidden]", "x".repeat(196))), "{shown}");
    let kept = format!("{shown}{next:?}{}", on.on_disk());
    assert!(!kept.contains("hunt") && !kept.contains("er2"), "{kept}");
}

/// What a program shows of a typed password, and what it prints of it later, reaches nothing that is kept or passed on.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_typed_password_reaches_no_store() {
    const TYPED: &str = "hunter2-비밀";
    let on = asking();
    let call = on.ask(
        "p1",
        "$s = Read-Host '관리자 비밀번호' -AsSecureString; $p = [Net.NetworkCredential]::new('', $s).Password; \"length $($p.Length)\"; \"again $p\"; [Console]::Error.WriteLine(\"err $p\")",
    );
    let prompt = on.prompt("").await;
    assert_eq!((prompt.kind, prompt.question.as_str()), (PromptKind::Password, "관리자 비밀번호:"));
    assert_eq!(on.reply(&prompt.id, text(TYPED)).await, Err(PromptRefusal::SecretOnly));
    let handle = ProcessHandle::from("task-p1");
    let mut replay = on.rig.manager.subscribe(&handle, Some(0)).unwrap();
    assert_eq!(on.reply(&prompt.id, secret(TYPED)).await, Ok(PromptOutcome::Accepted));
    let result = result(call).await;
    assert!(result.contains("length 10") && result.contains("again [hidden]") && result.contains("err [hidden]"), "{result}");
    let mut kept = result;
    while let Some(ProcessEvent::Output { bytes, .. }) = tokio::time::timeout(LIMIT, replay.next()).await.unwrap() {
        kept.push_str(&String::from_utf8_lossy(&bytes));
    }
    kept.push_str(&format!("{}{:?}", on.on_disk(), on.runtime.prompts()));
    assert!(!kept.contains("hunter2") && !kept.contains("****"), "{kept}");
}

fn walk(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        if entry.path().is_dir() { files.extend(walk(&entry.path())) } else { files.push(entry.path()) }
    }
    files
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_node_and_a_python_program_ask_one_question_after_another() {
    let on = asking();
    let node = on.script(
        "ask.mjs",
        "import readline from 'node:readline/promises';\nconst rl = readline.createInterface({ input: process.stdin, output: process.stdout });\nconst name = await rl.question('행사 이름을 입력하세요: ');\nconsole.log('이름 ' + name);\nconst ok = await rl.question('Go on? (y/n) ');\nconsole.log(process.stdout.isTTY + ' ' + ok);\nrl.close();\nprocess.exitCode = 4;\n",
    );
    let call = on.ask("n1", &format!("node '{node}'"));
    let first = on.prompt("").await;
    assert_eq!((first.kind, first.question.as_str()), (PromptKind::Text, "행사 이름을 입력하세요:"));
    on.reply(&first.id, text("신년 할인")).await.unwrap();
    let second = on.prompt(&first.id).await;
    assert_eq!((second.kind, second.reply.as_deref()), (PromptKind::YesNo, Some("이름 신년 할인")));
    on.reply(&second.id, text("n")).await.unwrap();
    let shown = result(call).await;
    assert!(shown.contains("이름 신년 할인") && shown.contains("true n") && shown.contains("[exit code: 4]"), "{shown}");

    let python = on.script(
        "ask.py",
        "import getpass\np = getpass.getpass('Password: ')\nprint('ok' if p == 's3cret!' else 'no', flush=True)\nprint(input('Code (6 digits): '))\n",
    );
    let call = on.ask("n2", &format!("python '{python}'"));
    let first = on.prompt(&second.id).await;
    assert_eq!(first.kind, PromptKind::Password);
    on.reply(&first.id, secret("s3cret!")).await.unwrap();
    let second = on.prompt(&first.id).await;
    assert_eq!((second.reply.as_deref(), second.kind), (Some("ok"), PromptKind::Code));
    on.reply(&second.id, secret("482190")).await.unwrap();
    let shown = result(call).await;
    assert!(shown.contains("ok\nCode (6 digits):\n[hidden]") && !shown.contains("s3cret!") && !shown.contains("482190"), "{shown}");
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_first_answer_wins_and_the_later_one_is_told_whose_it_was() {
    let on = asking();
    let call = on.ask("r1", "$a = Read-Host 'Name?'; \"got <$a>\"; Read-Host 'Next?'");
    let prompt = on.prompt("").await;
    let answer = |text: &'static str, by: &'static str| {
        let (runtime, processes, id) = (on.runtime.clone(), on.rig.manager.clone(), prompt.id.clone());
        tokio::spawn(async move { runtime.reply_to_prompt(&processes, &id, super::interactive::text(text), by).await.unwrap() })
    };
    let (pc, phone) = (answer("pc", "PC"), answer("phone", "Phone"));
    let (pc, phone) = (pc.await.unwrap(), phone.await.unwrap());
    let (winner, late) = if pc == PromptOutcome::Accepted { ("PC", phone) } else { ("Phone", pc) };
    let PromptOutcome::Ended(ended) = late else { panic!("both answers were taken") };
    assert_eq!((ended.end, ended.by.as_deref()), (PromptEnd::Answered, Some(winner)));
    // The next question is another prompt: an answer to the old one never reaches it.
    let next = on.prompt(&prompt.id).await;
    assert_eq!(next.reply, Some(format!("got <{}>", winner.to_lowercase())));
    assert!(matches!(on.reply(&prompt.id, text("late")).await, Ok(PromptOutcome::Ended(_))));
    assert_eq!(on.reply("task-r1:99", text("x")).await, Ok(PromptOutcome::Gone));
    on.reply(&next.id, PromptReply::Stop).await.unwrap();
    let shown = result(call).await;
    assert!(shown.contains("[input: stopped by the user at its question]") && !shown.contains("late"), "{shown}");
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_is_withdrawn_when_the_command_goes_on_by_itself() {
    let (on, gate) = (asking(), Gate::new());
    let call = on.ask("w1", &format!("[Console]::Write('Overwrite? [y/n] '); {}; 'skipped'", gate.wait()));
    let prompt = on.prompt("").await;
    gate.open().await;
    assert_eq!(on.ended(&prompt.id).await.end, PromptEnd::Withdrawn);
    assert_eq!(
        on.reply(&prompt.id, text("y")).await,
        Ok(PromptOutcome::Ended(EndedPrompt { id: prompt.id.clone(), owner: ThreadId::from("t"), end: PromptEnd::Withdrawn, by: None }))
    );
    let shown = result(call).await;
    assert!(shown.contains("skipped") && !shown.contains("[input:"), "{shown}");
}

/// The process manager counts a limit on whatever the command waits for, so an interactive command is started without one: its job keeps it.
#[tokio::test]
async fn an_interactive_command_is_started_without_its_run_limit() {
    let rig = super::rig();
    for (call, interactive) in [("i1", true), ("i2", false)] {
        rig.shell.call(&ctx(&rig, call), serde_json::json!({ "command": "echo hi", "interactive": interactive, "timeout_ms": 60_000 })).await.unwrap();
    }
    assert_eq!(*rig.processes.spawn_limits.lock().unwrap(), [None, Some(Duration::from_secs(60))]);
}

#[cfg(windows)]
#[tokio::test]
async fn a_run_limit_and_the_hold_stand_still_while_the_user_is_asked() {
    let on = asking();
    let call =
        on.run("d1", serde_json::json!({ "command": "$a = Read-Host 'Name?'; \"got $a\"", "interactive": true, "timeout_ms": 60_000, "wait_ms": 50_000 }));
    let prompt = on.prompt("").await;
    pass(Duration::from_secs(70)).await;
    on.reply(&prompt.id, text("Ada")).await.unwrap();
    let shown = result(call).await;
    assert!(shown.contains("got Ada"), "{shown}");
    // The limit still ends a command that asks nothing.
    let shown = result(on.run("d2", serde_json::json!({ "command": "'on'; Start-Sleep 40", "interactive": true, "timeout_ms": 1500 }))).await;
    assert!(shown.contains("[timeout: 1500ms"), "{shown}");
}

/// An installer may stand silent behind its progress for as long as it takes: only what it asks after it is asked. A line that
/// may ask is shown after the long silence, and the command's limit goes on.
#[cfg(windows)]
#[tokio::test]
async fn silence_behind_progress_asks_nobody_and_a_line_that_may_ask_holds_no_limit() {
    let (on, installed, never) = (asking(), Gate::new(), Gate::new());
    let install =
        format!("'ready'; [Console]::Write('Preparing: 100.0%'); {}; ''; $s = Read-Host 'Password' -AsSecureString; \"length $($s.Length)\"", installed.wait());
    let install = on.run("s1", serde_json::json!({ "command": install, "interactive": true, "wait_ms": 600_000 }));
    let may = format!("'ready'; [Console]::Write('Name: '); {}", never.wait());
    let may = on.run("s2", serde_json::json!({ "command": may, "interactive": true, "timeout_ms": 50_000 }));
    on.wrote("task-s1", "ready").await;
    on.wrote("task-s2", "ready").await;
    pass(Duration::from_secs(30)).await;
    let prompt = on.prompt("").await;
    assert_eq!((prompt.task_id.as_str(), prompt.question.as_str(), prompt.certainty), ("task-s2", "Name:", PromptCertainty::Maybe));
    let waiting = on.runtime.get_by_id("task-s2").unwrap().render(false, None);
    assert!(waiting.contains("input: may be waiting for the user"), "{waiting}");
    pass(Duration::from_secs(20)).await;
    let shown = result(may).await;
    assert!(shown.contains("[timeout: 50000ms"), "{shown}");
    installed.open().await;
    let password = on.prompt(&prompt.id).await;
    assert_eq!(
        (password.id.as_str(), password.kind, password.certainty),
        ("task-s1:2", PromptKind::Password, PromptCertainty::Asked),
        "the progress was asked"
    );
    on.reply(&password.id, secret("hunter2")).await.unwrap();
    let shown = result(install).await;
    assert!(shown.contains("length 7"), "{shown}");
}

/// The deadlines stand still for a quarter of an hour; the question stays open after it, until the command's own limit.
#[cfg(windows)]
#[tokio::test]
async fn a_question_nobody_answers_ends_nothing_and_the_owner_is_told_once() {
    const QUARTER: Duration = Duration::from_secs(15 * 60);
    let on = asking();
    let run = |call: &str, limit: u64| {
        let command = "$a = Read-Host 'Name?'; \"got $a\"";
        on.run(call, serde_json::json!({ "command": command, "interactive": true, "background": true, "timeout_ms": limit }))
    };
    result(run("e1", 0)).await;
    let prompt = on.prompt("").await;
    pass(QUARTER).await;
    let told = on.told_of("task-e1:check-in:").await;
    assert!(told.contains("has not answered yet") && !told.contains("run limit"), "{told}");
    let waiting = on.runtime.get_by_id("task-e1").unwrap().render(false, None);
    assert!(waiting.contains("input: the user has not answered yet; the command still waits"), "{waiting}");
    pass(QUARTER).await;
    assert_eq!(on.reply(&prompt.id, text("Ada")).await, Ok(PromptOutcome::Accepted));
    let done = on.completion("task-e1").await;
    assert!(done.contains("got Ada") && done.contains("<input>answered by the user</input>"), "{done}");
    assert_eq!(on.told.0.lock().unwrap().len(), 2, "one check-in and the completion");

    result(run("e2", 60_000)).await;
    let prompt = on.prompt(&prompt.id).await;
    pass(QUARTER).await;
    on.told_of("task-e2:check-in:").await;
    assert_eq!(on.runtime.prompts().0, [prompt], "its time is over and it stands");
    pass(Duration::from_secs(60)).await;
    let done = on.completion("task-e2").await;
    assert!(done.contains("timed out") && done.contains("<input>the user had not answered when its run limit was reached</input>"), "{done}");
}

/// Closing a question ends that one: the command no longer holds its call for it, and its next question is asked.
#[cfg(windows)]
#[tokio::test]
async fn a_closed_question_does_not_come_back_and_the_next_one_is_asked() {
    let (on, goes_on) = (asking(), Gate::new());
    let command = format!("[Console]::Write('Name? '); {}; [Console]::Write('Sure? [y/n] '); Read-Host", goes_on.wait());
    let call = on.run("x1", serde_json::json!({ "command": command, "interactive": true, "wait_ms": 60_000 }));
    let prompt = on.prompt("").await;
    assert_eq!(on.reply(&prompt.id, PromptReply::Dismiss).await, Ok(PromptOutcome::Accepted));
    pass(Duration::from_secs(60)).await;
    let shown = result(call).await;
    assert!(shown.contains("moved to background") && !shown.contains("input:"), "{shown}");
    goes_on.open().await;
    let next = on.prompt(&prompt.id).await;
    assert_eq!((next.id.as_str(), next.kind), ("task-x1:2", PromptKind::YesNo), "the closed one was asked again");
    on.reply(&next.id, PromptReply::Stop).await.unwrap();
    on.completion("task-x1").await;
}

/// `choice` reads the hidden console of an ordinary background command: a person may stop it, or have it run again where it can ask.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_ordinary_command_found_waiting_is_run_again_interactively_by_a_person() {
    let on = asking();
    on.runtime.check_in_watchers.store(false, std::sync::atomic::Ordering::SeqCst);
    let command = "choice /m Proceed; \"code $LASTEXITCODE\"";
    result(on.run("o1", serde_json::json!({ "command": command, "background": true }))).await;
    on.wrote("task-o1", "Proceed").await;
    while on.runtime.prompts().0.is_empty() {
        on.clock.fetch_add(20_000, std::sync::atomic::Ordering::SeqCst);
        on.runtime.look_for_prompt(&ThreadId::from("t")).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    let prompt = on.prompt("").await;
    assert_eq!((prompt.interactive, prompt.can_rerun, prompt.question.as_str()), (false, true, "Proceed [Y,N]?"));
    assert_eq!(on.reply(&prompt.id, text("y")).await, Err(PromptRefusal::NotOffered));
    assert_eq!(on.reply(&prompt.id, PromptReply::RunInteractively).await, Ok(PromptOutcome::Accepted));
    let first = on.completion("task-o1").await;
    assert!(first.contains("run again interactively as task task-o1-again"), "{first}");
    let again = on.prompt(&prompt.id).await;
    assert_eq!((again.task_id.as_str(), again.interactive, again.kind), ("task-o1-again", true, PromptKind::YesNo));
    on.reply(&again.id, text("n")).await.unwrap();
    let second = on.completion("task-o1-again").await;
    assert!(second.contains("code 2") && second.contains("<input>answered by the user</input>"), "{second}");
}
