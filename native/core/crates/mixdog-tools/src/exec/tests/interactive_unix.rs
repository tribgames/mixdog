//! What a Unix terminal tells of a question, and a shell that reads a secret without ending its line.

use super::interactive::asking;
use super::interactive::result;
use super::interactive::secret;
use super::interactive::text;
use super::interactive::walk;
use crate::exec::PromptKind;
use crate::exec::PromptOutcome;
use crate::exec::PromptRefusal;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_terminal_that_hides_what_is_typed_asks_for_a_secret_and_the_next_question_on_its_line_is_seen() {
    let on = asking();
    let call = on.ask("u1", "read -rsp 'Word: ' a; read -rp 'Name: ' b; echo \"$a ${#a} $b\"");
    let first = on.prompt("").await;
    assert_eq!((first.question.as_str(), first.kind), ("Word:", PromptKind::Password));
    assert_eq!(on.reply(&first.id, text("hunter2")).await, Err(PromptRefusal::SecretOnly));
    assert_eq!(on.reply(&first.id, secret("hunter2")).await, Ok(PromptOutcome::Accepted));
    let second = on.prompt(&first.id).await;
    assert_eq!((second.question.as_str(), second.kind), ("Name:", PromptKind::Text));
    assert_eq!(on.reply(&second.id, text("Ada")).await, Ok(PromptOutcome::Accepted));
    let shown = result(call).await;
    assert!(shown.contains("[hidden] 7 Ada"), "{shown}");
    let mut kept = shown;
    for entry in walk(on.rig.dir.path()) {
        kept.push_str(&String::from_utf8_lossy(&std::fs::read(entry).unwrap()));
    }
    assert!(!kept.contains("hunter2"), "{kept}");
}

/// A line editor reads key by key and shows what is typed itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_line_editor_asks_for_no_secret() {
    let on = asking();
    let call = on.ask("u2", "read -rep 'Name: ' a; echo \"got $a\"");
    let prompt = on.prompt("").await;
    assert_eq!(prompt.kind, PromptKind::Text);
    on.reply(&prompt.id, text("Ada")).await.unwrap();
    let shown = result(call).await;
    assert!(shown.contains("got Ada"), "{shown}");
}

/// A terminal set to single keys gets the key alone: an Enter behind it would answer the next question.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_single_key_is_typed_without_an_enter() {
    let on = asking();
    let call = on.ask("u3", "read -rn1 -p 'Go on? ' a; echo; read -rp 'Name: ' b; echo \"<$a> <$b>\"");
    let first = on.prompt("").await;
    on.reply(&first.id, text("y")).await.unwrap();
    let second = on.prompt(&first.id).await;
    assert_eq!(second.question, "Name:");
    on.reply(&second.id, text("Ada")).await.unwrap();
    let shown = result(call).await;
    assert!(shown.contains("<y> <Ada>"), "{shown}");
}

/// The read of the terminal itself tells that a command waits, whatever its last line says.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_command_that_reads_the_terminal_waits_whatever_it_wrote() {
    let on = asking();
    let call = on.ask("u4", "echo 'Type the name of the site'; read -r a; echo \"got $a\"");
    let prompt = tokio::time::timeout(std::time::Duration::from_secs(10), on.prompt("")).await.expect("seen by its read, not by its silence");
    assert_eq!((prompt.question.as_str(), prompt.kind), ("Type the name of the site", PromptKind::Text));
    on.reply(&prompt.id, text("Ada")).await.unwrap();
    let shown = result(call).await;
    assert!(shown.contains("got Ada"), "{shown}");
}
