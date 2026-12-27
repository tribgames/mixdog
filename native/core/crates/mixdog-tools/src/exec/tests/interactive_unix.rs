//! What a Unix terminal tells of a question, and a shell that reads a secret without ending its line.

use super::interactive::asking;
#[cfg(target_os = "linux")]
use super::interactive::pass;
use super::interactive::result;
use super::interactive::secret;
use super::interactive::text;
use crate::exec::PromptCertainty;
use crate::exec::PromptKind;
use crate::exec::PromptOutcome;
use crate::exec::PromptRefusal;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_terminal_that_hides_what_is_typed_asks_for_a_secret_and_the_next_question_on_its_line_is_seen() {
    let on = asking();
    let call = on.ask("u1", "read -rsp 'Word: ' a; read -rp 'Name? ' b; echo \"$a ${#a} $b\"");
    let first = on.prompt("").await;
    assert_eq!((first.question.as_str(), first.kind, first.certainty), ("Word:", PromptKind::Password, PromptCertainty::Asked));
    assert_eq!(on.reply(&first.id, text("hunter2")).await, Err(PromptRefusal::SecretOnly));
    assert_eq!(on.reply(&first.id, secret("hunter2")).await, Ok(PromptOutcome::Accepted));
    let second = on.prompt(&first.id).await;
    assert_eq!((second.question.as_str(), second.kind), ("Name?", PromptKind::Text));
    assert_eq!(on.reply(&second.id, text("Ada")).await, Ok(PromptOutcome::Accepted));
    let shown = result(call).await;
    assert!(shown.contains("[hidden] 7 Ada"), "{shown}");
    let kept = shown + &on.on_disk();
    assert!(!kept.contains("hunter2"), "{kept}");
}

/// A line editor reads key by key and shows what is typed itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_line_editor_asks_for_no_secret() {
    let on = asking();
    let call = on.ask("u2", "read -rep 'Name? ' a; echo \"got $a\"");
    let prompt = on.prompt("").await;
    assert_eq!(prompt.kind, PromptKind::Text);
    on.reply(&prompt.id, text("Ada")).await.unwrap();
    let shown = result(call).await;
    assert!(shown.contains("got Ada"), "{shown}");
}

/// A read of the terminal behind a line that asks nothing is shown as one that may ask, after the long silence.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_command_that_reads_the_terminal_behind_plain_text_may_ask() {
    let on = asking();
    let call = on.ask("u4", "echo 'Type the name of the site'; read -r a; echo \"got $a\"");
    on.wrote("task-u4", "name of the site").await;
    pass(std::time::Duration::from_secs(30)).await;
    let prompt = on.prompt("").await;
    assert_eq!((prompt.question.as_str(), prompt.kind, prompt.certainty), ("Type the name of the site", PromptKind::Text, PromptCertainty::Maybe));
    on.reply(&prompt.id, text("Ada")).await.unwrap();
    let shown = result(call).await;
    assert!(shown.contains("got Ada"), "{shown}");
}

/// The key itself is what a program that waits for any key waits for: it is sent though the answer is empty.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_empty_answer_sends_enter_to_a_program_that_reads_single_keys() {
    let on = asking();
    let call = on.ask("u5", "read -rn1 -p 'Press any key to continue ' a; echo; echo went on");
    let prompt = on.prompt("").await;
    assert_eq!(prompt.kind, PromptKind::Key);
    on.reply(&prompt.id, text("")).await.unwrap();
    let shown = result(call).await;
    assert!(shown.contains("went on"), "{shown}");
}

/// A terminal that begins to hide what is typed after its question was shown turns that question private by itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_question_whose_terminal_begins_to_hide_input_turns_private() {
    let on = asking();
    let call = on.ask("u6", "(sleep 3; stty -echo </dev/tty) & read -rp 'Enter the word: ' a; echo; echo \"length ${#a}\"");
    let prompt = on.prompt("").await;
    assert_eq!(prompt.kind, PromptKind::Text);
    let private = on.seen("the question did not turn private", |open, _| open.into_iter().find(|open| open.kind == PromptKind::Password)).await;
    assert_eq!((private.id.as_str(), private.certainty), (prompt.id.as_str(), PromptCertainty::Asked));
    assert_eq!(on.reply(&prompt.id, text("hunter2")).await, Err(PromptRefusal::SecretOnly));
    assert_eq!(on.reply(&prompt.id, secret("hunter2")).await, Ok(PromptOutcome::Accepted));
    let shown = result(call).await;
    assert!(shown.contains("length 7") && !shown.contains("hunter2"), "{shown}");
}
