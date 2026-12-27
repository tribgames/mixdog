//! Commands that ask the user, with real programs in a real pseudo-console. What only a Unix terminal does is in
//! [`super::interactive_unix`].

#![cfg_attr(unix, allow(dead_code, unused_imports, reason = "the tests here drive PowerShell; those of a Unix terminal use a part of the harness"))]

use std::time::Duration;

use super::*;
use crate::exec::EndedPrompt;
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
    async fn seen<T>(&self, missing: &str, find: impl Fn(Vec<ShellPrompt>, Option<EndedPrompt>) -> Option<T>) -> T {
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
        let found = async {
            loop {
                if let Some(told) = self.told.0.lock().unwrap().iter().find(|told| told.starts_with(&format!("{task} "))).cloned() {
                    return told;
                }
                self.told.1.notified().await;
            }
        };
        tokio::time::timeout(LIMIT, found).await.expect("no completion came")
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
#[cfg(windows)]
async fn pass(by: Duration) {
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
    let call = on.ask("y1", "$a = Read-Host '보관함으로 옮길까요? [y/n]'; \"답: $a\"; exit 3");
    let prompt = on.prompt("").await;
    assert_eq!((prompt.kind, prompt.question.as_str(), prompt.interactive), (PromptKind::YesNo, "보관함으로 옮길까요? [y/n]:", true));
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

/// The person judges by the command whether to answer: an inline script is shown as the agent wrote it, not as the file it runs from.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_names_the_command_as_it_was_written() {
    let on = asking();
    let written = format!("{} -c \"print('got ' + input('Password: '))\"", if cfg!(windows) { "python" } else { "python3" });
    let call = on.ask("i1", &written);
    let prompt = on.prompt("").await;
    assert_eq!(prompt.command, written);
    on.reply(&prompt.id, secret("hunter2")).await.unwrap();
    assert!(result(call).await.contains("got [hidden]"));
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

/// The code a native program left behind is told once, in the header, and its line is no output.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_last_native_exit_code_is_no_line_of_the_output() {
    let on = asking();
    for (n, tail) in ["'after'", "[Console]::Write('after')"].into_iter().enumerate() {
        let shown = result(on.ask(&format!("l{n}"), &format!("cmd /c 'exit 5'; {tail}"))).await;
        assert_eq!(shown.trim(), "[exit code: 0]\n[note: final $LASTEXITCODE=5]\n\nafter", "{shown:?}");
    }
    let shown = result(on.run("l9", serde_json::json!({ "command": "cmd /c 'exit 5'; 'after'", "interactive": true, "background": true }))).await;
    assert!(shown.contains("task-l9"), "{shown}");
    let told = on.completion("task-l9").await;
    assert!(told.contains("after") && told.matches("$LASTEXITCODE=5").count() == 1, "{told}");
}

/// The answer that came in the last moment took the prompt: the time that ran out meanwhile ends nothing.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_answer_in_the_last_moment_is_not_ended_as_expired() {
    let (on, gate) = (asking(), Gate::new());
    let call = on.ask("m1", &format!("$a = Read-Host 'Name?'; {}; \"got $a\"", gate.wait()));
    let prompt = on.prompt("").await;
    assert_eq!(on.reply(&prompt.id, text("Ada")).await, Ok(PromptOutcome::Accepted));
    on.runtime.expire_prompt(&on.runtime.get_by_id("task-m1").unwrap(), &on.rig.manager);
    gate.open().await;
    let shown = result(call).await;
    assert!(shown.contains("got Ada") && shown.contains("[input: answered by the user]"), "{shown}");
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
        "import readline from 'node:readline/promises';\nconst rl = readline.createInterface({ input: process.stdin, output: process.stdout });\nconst name = await rl.question('행사 이름: ');\nconsole.log('이름 ' + name);\nconst ok = await rl.question('Go on? (y/n) ');\nconsole.log(process.stdout.isTTY + ' ' + ok);\nrl.close();\nprocess.exitCode = 4;\n",
    );
    let call = on.ask("n1", &format!("node '{node}'"));
    let first = on.prompt("").await;
    assert_eq!((first.kind, first.question.as_str()), (PromptKind::Text, "행사 이름:"));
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
async fn colours_and_progress_leave_the_lines_a_person_would_read() {
    let on = asking();
    let script = on.script(
        "progress.mjs",
        "const wait = (ms) => new Promise((done) => setTimeout(done, ms));\nconsole.log('\\x1b[1;32mstart\\x1b[0m');\nfor (let n = 0; n <= 100; n += 10) { process.stdout.write(`\\r\\x1b[36mdownload ${n}%\\x1b[0m`); await wait(20); }\nprocess.stdout.write('\\n');\nconsole.log('a 0\\nb 0');\nfor (let n = 1; n < 6; n++) { process.stdout.write(`\\x1b[2A\\x1b[2Ka ${n}\\n\\x1b[2Kb ${n}\\n`); await wait(20); }\nconsole.log('done');\n",
    );
    let shown = result(on.ask("c1", &format!("node '{script}'"))).await;
    assert_eq!(shown.trim(), "[exit code: 0]\n\nstart\ndownload 100%\na 5\nb 5\ndone", "{shown:?}");
    assert!(on.runtime.prompts().1.is_none(), "nothing was asked");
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

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_question_nobody_answers_ends_the_command_with_a_plain_result() {
    let on = asking();
    on.runtime.set_answer_wait(Duration::from_millis(500));
    let call = on.ask("e1", "'before'; Read-Host 'Name?'");
    let prompt = on.prompt("").await;
    assert_eq!(on.ended(&prompt.id).await.end, PromptEnd::Expired);
    let shown = result(call).await;
    assert!(shown.starts_with("Error: [shell-run-failed] [input: expired: the user did not answer within 15 minutes, so the command was ended]"), "{shown}");
    assert!(shown.contains("before"), "{shown}");
}

#[cfg(windows)]
#[tokio::test]
async fn a_closed_prompt_does_not_come_back_and_the_command_goes_to_the_background() {
    let (on, goes_on, asked_again, other) = (asking(), Gate::new(), Gate::new(), Gate::new());
    let again = "[Console]::Write('Sure? [y/n] ')";
    let asks_twice = format!("[Console]::Write('Name? '); {}; {again}; {}; Read-Host", goes_on.wait(), asked_again.wait());
    let asks_later = format!("{}; Start-Sleep -Milliseconds 300; {again}; Read-Host", other.wait());
    let run = |call: &str, command: &str| on.run(call, serde_json::json!({ "command": command, "interactive": true, "wait_ms": 60_000 }));
    let (closed, asking_still) = (run("x1", &asks_twice), run("x2", &asks_later));
    let prompt = on.prompt("").await;
    assert_eq!(on.reply(&prompt.id, PromptReply::Dismiss).await, Ok(PromptOutcome::Accepted));
    goes_on.open().await;
    asked_again.open().await;
    // The same question, asked later by a command whose prompt nobody closed, does open one.
    other.open().await;
    on.prompt(&prompt.id).await;
    let open: Vec<String> = on.runtime.prompts().0.into_iter().map(|open| open.task_id).collect();
    assert_eq!(open, ["task-x2"], "the closed prompt came back");
    pass(Duration::from_secs(60)).await;
    let shown = result(closed).await;
    assert!(shown.contains("moved to background") && !shown.contains("input:"), "{shown}");
    for task in ["task-x1", "task-x2"] {
        on.rig.manager.kill(&ProcessHandle::from(task)).unwrap();
    }
    on.completion("task-x1").await;
    result(asking_still).await;
}

/// `choice` reads the hidden console of an ordinary background command: a person may stop it, or have it run again where it can ask.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_ordinary_command_found_waiting_is_run_again_interactively_by_a_person() {
    let on = asking();
    on.runtime.check_in_watchers.store(false, std::sync::atomic::Ordering::SeqCst);
    let command = "choice /m Proceed; \"code $LASTEXITCODE\"";
    result(on.run("o1", serde_json::json!({ "command": command, "background": true }))).await;
    let job = on.runtime.get_by_id("task-o1").unwrap();
    tokio::time::timeout(LIMIT, async {
        while !job.viewer_tail_lines(5, 1000).contains("Proceed") {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    for _ in 0..4 {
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
