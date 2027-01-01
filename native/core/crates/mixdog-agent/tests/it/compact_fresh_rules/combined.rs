//! The note and the addition to the running history by one fork of the session's warm request, and each on its own where that
//! cannot be or its answer is not taken.

use super::written::{Prepares, planned, point, swap, talk};
use super::*;

use std::time::Duration;

use mixdog_agent::compact::kept::Held;
use mixdog_agent::compact::prep::SummaryPrep;
use mixdog_agent::compact::recap::Recap;
use mixdog_agent::compact::running::{RuleEntry, RunningSummary};
use mixdog_core_api::domain::provider::{ModelRequest, RequestOptions};
use summary_run::SummaryMode;

const HEADER: &str = "A previous model worked on this task and produced the compacted handoff summary below.\nmessages=9 sha256=00 roles=user:9";

/// A session whose saved request shows `saved`.
struct Shows {
    model: Arc<Model>,
    saved: Option<Vec<AgentMessage>>,
    warm: bool,
}

#[async_trait]
impl summary_run::ForkSource for Shows {
    fn warm(&self) -> bool {
        self.warm
    }
    fn request(&self) -> Option<summary_run::ForkRequest> {
        Fork(self.model.clone(), true).request()
    }
    async fn send(&self, route: &summary_run::SummaryRoute) -> Result<SummaryResponse, SummaryFailure> {
        Fork(self.model.clone(), true).send(route).await
    }
    async fn saved(&self) -> Option<Arc<ModelRequest>> {
        let messages = mixdog_agent::project::project_for_wire(self.saved.as_ref()?);
        Some(Arc::new(ModelRequest { model: "own".into(), messages, tools: Vec::new(), options: RequestOptions::default() }))
    }
    async fn send_prompt(&self, _: &summary_run::SummaryRoute, prompt: &str) -> Result<SummaryResponse, SummaryFailure> {
        self.model.answer(Piece::Both, prompt, "fork").await
    }
}

/// A recap of about 1,850 tokens.
fn recap(n: usize) -> String {
    format!("[{n}] it began so\n{} and it ended {n}", "was done ".repeat(800))
}

/// What the last compaction left: `recaps` recaps beside a history.
fn left(recaps: usize) -> Kept {
    let recaps = (0..recaps).map(|n| Held {
        recap: Recap { first: format!("f{n}"), last: format!("l{n}"), element: "key".into(), category: "fact".into(), text: recap(n) },
        ..Held::default()
    });
    Kept {
        running: RunningSummary { rules: Vec::new(), history: "- it began".into() },
        recaps: recaps.collect(),
        note: "open: tests".into(),
        ..Kept::default()
    }
}

fn conversation_after(kept: &Kept) -> Vec<AgentMessage> {
    let mut messages = vec![system("rules"), kept.message(HEADER), mixdog_agent::compact::messages::context_ack_message()];
    messages.extend(talk(0, 7, 1_600));
    messages
}

fn count_in(prompt: &str) -> usize {
    prompt.split_once("The first ").unwrap().1.split_once(' ').unwrap().0.parse().expect("a number")
}

fn both(prompt: &str, addition: &str) -> String {
    let count = count_in(prompt);
    let (first, last) = (r#"{"number":1,"first":"[0] it began so"}"#, format!(r#"{{"number":{count},"last":"and it ended {}"}}"#, count - 1));
    format!("NOTE:\nfound by the fork\nEND NOTE\nBLOCK: {first}\nBLOCK: {last}\nHISTORY:\n{addition}\nEND HISTORY")
}

fn writing_from(model: &Arc<Model>, saved: Option<&[AgentMessage]>, warm: bool, mode: SummaryMode) -> (FreshCompactor, Arc<SummaryPrep>) {
    writing_note(model, saved, warm, mode, false)
}

fn writing_note(model: &Arc<Model>, saved: Option<&[AgentMessage]>, warm: bool, mode: SummaryMode, alone: bool) -> (FreshCompactor, Arc<SummaryPrep>) {
    let mut compactor = writing(model, "openai", 200_000, true);
    let prep = Arc::new(SummaryPrep::new());
    let fork = Arc::new(Shows { model: model.clone(), saved: saved.map(<[AgentMessage]>::to_vec), warm });
    let mut plan = planned(fork, Arc::new(Routes(model.clone(), 200_000)), mode);
    plan.config.note_alone = alone;
    compactor.summary = Some(Arc::new(Prepares(plan, prep.clone())));
    (compactor, prep)
}

async fn compacted(model: &Arc<Model>, messages: &[AgentMessage]) -> Kept {
    let (compactor, _) = writing_from(model, Some(messages), true, SummaryMode::Smart);
    Kept::of(summary_of(&compactor.compact(request(messages, false)).await.expect("compacts").messages))
}

/// The merges that were to add to the history.
fn additions(model: &Model) -> Vec<String> {
    model.asked(Piece::Merge).into_iter().filter(|prompt| prompt.contains("The addition takes at most")).collect()
}

/// The first recaps of `next`, those of the last compaction, by their numbers.
fn stays(next: &Kept) -> Vec<usize> {
    (0..40).filter(|n| next.recaps.iter().any(|held| held.recap.text == recap(*n))).collect()
}

/// One request writes both, and removes the recaps it names; the rules are read beside it, from the user's own words.
#[tokio::test(start_paused = true)]
async fn one_fork_writes_the_note_and_the_addition() {
    let model = Model::new(1_000, |piece, prompt| match piece {
        Piece::Both => Ok(both(prompt, "- was added")),
        Piece::Merge if prompt.contains("ask0 ") => Ok(merged("not asked for", &[r#"ADD: {"quote":"please look at this","scope":"looking"}"#])),
        _ => usual(piece, prompt),
    });
    let kept = left(16);
    let messages = conversation_after(&kept);
    let (compactor, _) = writing_from(&model, Some(&messages), true, SummaryMode::Smart);
    let output = compactor.compact(request(&messages, false)).await.expect("compacts");
    let next = Kept::of(summary_of(&output.messages));
    let asked = model.asked(Piece::Both);
    let leaving = count_in(&asked[0]);
    assert!(asked.len() == 1 && (7..=9).contains(&leaving) && asked[0].contains("The addition takes at most 1500 tokens"), "{leaving}");
    assert_eq!((next.note.as_str(), next.running.history.as_str()), ("found by the fork", "- it began\n\n- was added"));
    assert_eq!(stays(&next), (leaving..16).collect::<Vec<_>>());
    assert_eq!(next.running.rules.len(), 1);
    assert!(model.asked(Piece::Note).is_empty() && additions(&model).is_empty());
    let rules = model.asked(Piece::Merge);
    // The words that did not go beside the recaps are read after them.
    assert!(
        rules.len() == 2
            && !rules[1].contains("is written separately this time")
            && rules[0].contains("is written separately this time")
            && rules[0].contains(&recap(0)),
        "{}",
        rules.len()
    );
    assert!(next.recaps.iter().all(|held| held.unread.is_empty()));
    assert!(output.summary_route.is_some_and(|route| route.forked && route.step == "session"));
    assert_eq!(output.usage.map(|usage| usage.output_tokens), Some(10 * model.sent.lock().unwrap().len() as u64), "all billed");
}

/// A permission for one piece of work ends with the recaps that leave, whoever writes their addition.
#[tokio::test]
async fn a_permission_used_up_in_what_leaves_is_taken_out() {
    let model = Model::new(0, |piece, prompt| match piece {
        Piece::Both => Ok(both(prompt, "- was added")),
        Piece::Merge if prompt.contains(&recap(0)) => Ok(merged("", &[r#"REMOVE: {"quote":"you may push this","scope":"git","evidence":"and it ended 0"}"#])),
        _ => usual(piece, prompt),
    });
    let mut kept = left(16);
    kept.running.rules.push(RuleEntry { quote: "you may push this".into(), scope: "git".into(), source: None, once: true });
    let next = compacted(&model, &conversation_after(&kept)).await;
    assert!(next.running.rules.is_empty() && next.running.history.ends_with("- was added") && additions(&model).is_empty());
}

/// An addition that is not taken is written by the merge of always, for itself alone: the note stays.
#[tokio::test]
async fn a_bad_addition_leaves_the_note_and_is_written_by_a_merge() {
    type Bad = fn(&str) -> String;
    let bad: [Bad; 8] = [
        |good| good.replacen("\"number\":1,", "\"number\":2,", 1),
        |good| good.replacen("[0] it began", "[1] it began", 1),
        |good| good.replacen("BLOCK: {\"", "{\"", 1),
        |good| good.replace("\nHISTORY:", "\nBLOCK: {\"number\":99,\"last\":\"it ended 98\"}\nHISTORY:"),
        |good| good.replace("- was added", "- it began"),
        |good| good.replace("- was added", &"- was added to it\n".repeat(600)),
        |good| good.replace("END HISTORY", "<cut>"),
        |good| good.split_once("BLOCK:").unwrap().0.to_owned(),
    ];
    for (at, bad) in bad.into_iter().enumerate() {
        let model = Model::new(0, move |piece, prompt| match piece {
            Piece::Both => Ok(bad(&both(prompt, "- was added"))),
            _ => usual(piece, prompt),
        });
        let next = compacted(&model, &conversation_after(&left(16))).await;
        assert_eq!((next.note.as_str(), next.running.history.as_str()), ("found by the fork", "- it began\n\nwhat was merged"), "{at}");
        assert_eq!((model.asked(Piece::Both).len(), model.asked(Piece::Note).len(), additions(&model).len()), (1, 0, 1), "{at}");
        assert!(stays(&next).first().is_some_and(|first| additions(&model)[0].contains(&recap(first - 1)) && !additions(&model)[0].contains(&recap(*first))));
    }
}

/// A fork that answers without a note, or with none at all: the addition it gave stays, and the note is asked for by itself.
#[tokio::test]
async fn a_missing_note_leaves_the_addition() {
    let model = Model::new(0, |piece, prompt| match piece {
        Piece::Both => Ok(both(prompt, "- was added").replace("END NOTE\n", "")),
        _ => usual(piece, prompt),
    });
    let next = compacted(&model, &conversation_after(&left(16))).await;
    assert_eq!((next.note.as_str(), next.running.history.as_str()), ("what was found out", "- it began\n\n- was added"));
    assert_eq!((model.asked(Piece::Note), additions(&model).len()), (vec!["forked".to_owned()], 0));

    for (failure, forked) in [(SummaryFailure::Failed("gone".into()), false), (SummaryFailure::NotSent, true)] {
        let failure = Mutex::new(Some(failure));
        let model = Model::new(0, move |piece, prompt| match piece {
            Piece::Both => Err(failure.lock().unwrap().take().expect("asked once")),
            _ => usual(piece, prompt),
        });
        let next = compacted(&model, &conversation_after(&left(16))).await;
        assert_eq!((next.note.as_str(), next.running.history.as_str()), ("what was found out", "- it began\n\nwhat was merged"));
        assert_eq!(model.asked(Piece::Note) == ["forked"], forked, "one fork alone fails");
    }
}

/// That the recaps add nothing is asked for once more, of the merge, which then only has to say it too.
#[tokio::test]
async fn nothing_new_said_twice_lets_the_recaps_go() {
    let model = Model::new(0, |piece, prompt| match piece {
        Piece::Both => Ok(both(prompt, "(nothing new)")),
        Piece::Merge => Ok(merged("", &[])),
        _ => usual(piece, prompt),
    });
    let next = compacted(&model, &conversation_after(&left(16))).await;
    assert_eq!((next.running.history.as_str(), additions(&model).len()), ("- it began", 1));
    assert!(stays(&next).len() < 10);
}

/// Words no merge can read for rules stay unread, and the addition is not lost with them.
#[tokio::test]
async fn refused_words_do_not_cost_the_addition() {
    let model = Model::new(0, |piece, prompt| match piece {
        Piece::Both => Ok(both(prompt, "- was added")),
        Piece::Merge => Ok("I would rather not".to_owned()),
        _ => usual(piece, prompt),
    });
    let next = compacted(&model, &conversation_after(&left(16))).await;
    assert!(next.running.history.ends_with("- was added") && additions(&model).is_empty());
    assert!(next.recaps.iter().any(|held| held.unread.iter().any(|row| row.text.contains("ask0 "))));
}

/// Rules that could not be read beside what leaves cost nothing more than without a fork: with no addition the pass ends as one
/// that was never offered any, and an addition that came stays, the words being read by themselves where they can be.
#[tokio::test]
async fn rules_that_fail_beside_the_fork_leave_the_pass_as_it_would_have_been() {
    type Fails = fn(&str) -> Option<SummaryFailure>;
    let failures: [(&str, Fails); 3] = [
        ("not reached", |_| Some(SummaryFailure::Failed("no connection".into()))),
        ("too long together", |prompt| (prompt.contains(&recap(0)) && prompt.contains("ask0 ")).then(|| SummaryFailure::Overflow("too long".into()))),
        ("too long alone", |prompt| prompt.contains(&recap(0)).then(|| SummaryFailure::Overflow("too long".into()))),
    ];
    let kept = left(16);
    let messages = conversation_after(&kept);
    for (name, fails) in failures {
        for trigger in [CompactTrigger::Auto, CompactTrigger::Reactive] {
            let pass = async |offered: bool, addition: &'static str| {
                let model = Model::new(0, move |piece, prompt| match piece {
                    Piece::Both if addition.is_empty() => Ok("NOTE:\nwhat was found out\nEND NOTE".to_owned()),
                    Piece::Both => Ok(both(prompt, addition).replace("found by the fork", "what was found out")),
                    Piece::Merge => fails(prompt).map_or_else(|| usual(piece, prompt), Err),
                    _ => usual(piece, prompt),
                });
                let (compactor, _) = writing_from(&model, offered.then_some(&messages), true, SummaryMode::Smart);
                let out = compactor.compact(CompactRequest { trigger: trigger.clone(), ..request(&messages, false) }).await;
                assert_eq!(model.asked(Piece::Both).len(), usize::from(offered), "{name} {trigger:?} {addition}");
                (out.ok().map(|out| Kept::of(summary_of(&out.messages))), model)
            };
            let (alone, _) = pass(false, "").await;
            assert_eq!(alone.is_none(), name == "not reached" && trigger == CompactTrigger::Auto, "{name} {trigger:?}");
            for addition in ["", "(nothing new)"] {
                assert_eq!(pass(true, addition).await.0, alone, "{name} {trigger:?} {addition}");
            }

            let (next, model) = pass(true, "- was added").await;
            let (next, leaving) = (next.expect("the addition is there"), count_in(&model.asked(Piece::Both)[0]));
            assert_eq!(next.running.history, "- it began\n\n- was added", "{name} {trigger:?}");
            assert_eq!(stays(&next), (leaving..16).collect::<Vec<_>>(), "{name} {trigger:?}");
            let unread = next.recaps.iter().any(|held| !held.unread.is_empty());
            assert_eq!((unread, next.recaps.iter().all(|held| held.refused == 0)), (name == "not reached", true), "{name} {trigger:?}");
        }
    }
}

/// A compaction that has its note written anew does not wait for the one written ahead, also not behind other conversations.
#[tokio::test(start_paused = true)]
async fn a_history_someone_waits_for_goes_on_without_its_note() {
    let background = Model::new(600_000, usual);
    let model = Model::new(1_000, |piece, prompt| match piece {
        Piece::Both => Ok(both(prompt, "- was added")),
        _ => usual(piece, prompt),
    });
    let (others, held_up) = writing_from(&background, None, true, SummaryMode::Smart);
    let long = talk(0, 40, 1_600);
    assert!(held_up.settled(&point(&others, &long), 80_000, false));
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(background.out.lock().unwrap().0, 4, "every lane of what is only prepared");

    let messages = conversation_after(&left(20));
    let (compactor, prep) = writing_from(&model, Some(&messages), true, SummaryMode::Smart);
    assert!(prep.settled(&point(&compactor, &messages), 80_000, false));
    tokio::time::sleep(Duration::from_secs(1)).await;
    let waited = tokio::time::Instant::now();
    let held = prep.take_history(&point(&compactor, &messages)).await.and_then(|held| held.history).expect("a history");
    assert!(waited.elapsed() < Duration::from_secs(20), "{:?}", waited.elapsed());
    assert_eq!((held.kept.running.history.as_str(), model.asked(Piece::Both).len()), ("- it began\n\nwhat was merged", 0));
}

/// The note is written early only with a history that merges what its fork is shown.
#[tokio::test]
async fn a_note_starts_early_only_where_its_fork_can_write_an_addition() {
    use mixdog_agent::compact::history::{Covered, HeldHistory};
    use mixdog_agent::compact::prep::{PrepLimits, SwapPoint};
    let model = Model::new(0, |piece, prompt| match piece {
        Piece::Both => Ok(both(prompt, "- was added")),
        _ => usual(piece, prompt),
    });
    let kept = left(14);
    let mut merged = kept.clone();
    merged.running.history.push_str("\n\n- was added");
    merged.recaps.drain(..4);
    let none = Kept { recaps: Vec::new(), ..kept.clone() };
    let (compactor, _) = writing_from(&model, None, true, SummaryMode::Smart);
    let (cold, _) = writing_from(&model, None, false, SummaryMode::Smart);
    let long = |kept: &Kept| [conversation_after(kept), talk(7, 40, 1_600)].concat();
    let ahead = |kept: &Kept| HeldHistory { kept: kept.clone(), covers: Covered::default() };
    assert!(compactor.merges_ahead(&long(&kept), None) && compactor.merges_ahead(&long(&kept), Some(&ahead(&kept))));
    assert!(
        !compactor.merges_ahead(&long(&kept), Some(&ahead(&merged))) && !compactor.merges_ahead(&long(&none), None) && !cold.merges_ahead(&long(&kept), None)
    );

    for (kept, early) in [(&kept, true), (&none, false)] {
        let messages = long(kept);
        let (compactor, prep) = writing_from(&model, Some(&messages), true, SummaryMode::Smart);
        let limits = PrepLimits { trigger_tokens: 300_000, overrun_tokens: 0 };
        let here = || SwapPoint { limits, ..point(&compactor, &messages) };
        assert!(prep.settled(&here(), 265_000, false));
        assert_eq!(prep.take(&here()).await.expect("the history").note.is_some(), early);
    }
}

/// What the saved request does not show as it is now is not left to its fork, nor is anything in another mode or on a cold cache.
#[tokio::test]
async fn only_what_the_warm_request_shows_is_left_to_its_fork() {
    let kept = left(16);
    let messages = conversation_after(&kept);
    let (mut other_history, mut other_recap, mut marked) = (kept.clone(), kept.clone(), kept.clone());
    other_history.running.history.push_str(" long ago");
    other_recap.recaps[0].recap.text.push('.');
    marked.recaps[3].recap.text.push_str("\n</recap>");
    let cases = [
        ("stale history", Some(conversation_after(&other_history)), true, SummaryMode::Smart),
        ("stale recap", Some(conversation_after(&other_recap)), true, SummaryMode::Smart),
        ("ambiguous tags", Some(conversation_after(&marked)), true, SummaryMode::Smart),
        ("before the compaction", Some(talk(0, 7, 1_600)), true, SummaryMode::Smart),
        ("no request", None, true, SummaryMode::Smart),
        ("cold", Some(messages.clone()), false, SummaryMode::Smart),
        ("maintainer", Some(messages.clone()), true, SummaryMode::Maintainer),
        ("session", Some(messages.clone()), true, SummaryMode::Session),
    ];
    for (name, saved, warm, mode) in cases {
        let model = Model::new(0, usual);
        let (compactor, _) = writing_from(&model, saved.as_deref(), warm, mode);
        let next = Kept::of(summary_of(&compactor.compact(request(&messages, false)).await.expect("compacts").messages));
        assert_eq!((model.asked(Piece::Both).len(), model.asked(Piece::Note).len(), additions(&model).len()), (0, 1, 1), "{name}");
        assert_eq!(next.running.history, "- it began\n\nwhat was merged", "{name}");
        assert!(!model.asked(Piece::Merge).iter().any(|prompt| prompt.contains("written separately this time")), "{name}");
    }
}

/// Where its note is to be forked alone, a session has the merge written for itself, in the turn and ahead of it.
#[tokio::test]
async fn a_note_forked_alone_leaves_the_addition_to_a_merge() {
    for ahead in [false, true] {
        let messages = conversation_after(&left(20));
        let model = Model::new(0, usual);
        let (compactor, prep) = writing_note(&model, Some(&messages), true, SummaryMode::Smart, true);
        let history = if ahead {
            assert!(!compactor.merges_ahead(&messages, None) && prep.settled(&point(&compactor, &messages), 80_000, false));
            prep.take(&point(&compactor, &messages)).await.and_then(|held| held.history).expect("a history").kept.running.history
        } else {
            Kept::of(summary_of(&compactor.compact(request(&messages, false)).await.expect("compacts").messages)).running.history
        };
        assert_eq!(history, "- it began\n\nwhat was merged", "{ahead}");
        assert_eq!((model.asked(Piece::Both).len(), model.asked(Piece::Note), additions(&model).len()), (0, vec!["forked".to_owned()], 1), "{ahead}");
    }
}

/// More than one merge reads: the fork writes the first addition, and the next one goes on from there.
#[tokio::test]
async fn a_second_merge_of_the_pass_goes_on_from_the_forks_addition() {
    let model = Model::new(0, |piece, prompt| match piece {
        Piece::Both => Ok(both(prompt, "- was added")),
        _ => usual(piece, prompt),
    });
    let next = compacted(&model, &conversation_after(&left(24))).await;
    let (leaving, more) = (count_in(&model.asked(Piece::Both)[0]), additions(&model));
    assert!(more.len() == 1 && more[0].contains("- was added") && more[0].contains(&recap(leaving)) && !more[0].contains(&recap(leaving - 1)));
    assert_eq!(next.running.history, "- it began\n\n- was added\n\nwhat was merged");
}

/// A model that tells very many recaps at once leaves most of them out: a merge takes a dozen at most, and what one could read of
/// them leaves in parts that share its allowance. The fork, which names the blocks it read, takes them all.
#[tokio::test]
async fn many_short_recaps_leave_in_parts() {
    let short = |n: usize| format!("[{n}] it began so\n{} and it ended {n}", "was done ".repeat(320));
    let mut kept = left(44);
    kept.recaps.iter_mut().enumerate().for_each(|(n, held)| held.recap.text = short(n));
    let messages = conversation_after(&kept);
    let told = |prompt: &str| (0..44).filter(|n| prompt.contains(&short(*n))).collect::<Vec<_>>();
    let count = Mutex::new(0);
    let model = Model::new(0, move |piece, prompt| match piece {
        Piece::Both => Ok(both(prompt, "- was added")),
        Piece::Merge if prompt.contains("The addition takes at most") => {
            *count.lock().unwrap() += 1;
            Ok(merged(&format!("- part {}", count.lock().unwrap()), &[]))
        }
        _ => usual(piece, prompt),
    });
    let (compactor, _) = writing_from(&model, None, true, SummaryMode::Smart);
    let next = Kept::of(summary_of(&compactor.compact(request(&messages, false)).await.expect("compacts").messages));
    let parts = additions(&model);
    assert!(parts.len() == 2 && parts.iter().all(|part| part.contains("The addition takes at most 750 tokens")), "{}", parts.len());
    let (first, second) = (told(&parts[0]), told(&parts[1]));
    assert!(first.len() <= 12 && second.len() <= 12 && first.len() + second.len() > 12);
    assert_eq!([first, second].concat(), (0..44 - next.recaps.iter().filter(|held| held.recap.text.starts_with('[')).count()).collect::<Vec<_>>());
    assert!(parts[1].contains("- part 1") && next.running.history == "- it began\n\n- part 1\n\n- part 2", "{}", next.running.history);

    let model = Model::new(0, |piece, prompt| if piece == Piece::Both { Ok(both(prompt, "- was added")) } else { usual(piece, prompt) });
    let next = compacted(&model, &messages).await;
    assert!(count_in(&model.asked(Piece::Both)[0]) > 12 && next.running.history.starts_with("- it began\n\n- was added"));
}

/// Written ahead, the two parts are started together, and swapped in as long as the conversation is the one they were written from.
#[tokio::test(start_paused = true)]
async fn what_is_written_ahead_is_one_fork_too_and_goes_with_its_conversation() {
    let model = Model::new(1_000, |piece, prompt| match piece {
        Piece::Both => Ok(both(prompt, "- was added")),
        _ => usual(piece, prompt),
    });
    let kept = left(14);
    let messages = conversation_after(&kept);
    let (compactor, prep) = writing_from(&model, Some(&messages), true, SummaryMode::Smart);
    assert!(prep.settled(&point(&compactor, &messages), 80_000, false));
    tokio::time::sleep(Duration::from_millis(500)).await;
    let held = prep.take(&point(&compactor, &messages)).await.expect("held");
    assert!(held.history.is_some() && held.note.is_some());
    assert_eq!((model.asked(Piece::Both).len(), model.asked(Piece::Note).len(), additions(&model).len()), (1, 0, 0));
    let sent = model.sent.lock().unwrap().len();
    let next = Kept::of(summary_of(&swap(&compactor, &messages, &held).await));
    assert_eq!((next.note.as_str(), next.running.history.as_str()), ("found by the fork", "- it began\n\n- was added"));
    assert_eq!(model.sent.lock().unwrap().len(), sent, "nothing is written in the turn");

    let mut other = kept.clone();
    other.running.history.push_str("\n- and went on");
    let other = conversation_after(&other);
    let next = Kept::of(summary_of(&swap(&compactor, &other, &mixdog_agent::compact::prep::PreparedSummary { note: None, ..held }).await));
    assert!(next.running.history.starts_with("- it began\n- and went on") && !next.running.history.contains("- was added"), "{}", next.running.history);

    assert!(prep.settled(&point(&compactor, &messages), 80_000, false));
    assert!(prep.take(&point(&compactor, &other)).await.is_none(), "written from another conversation");
}

/// The merge a compaction left is not written in the background where the next note's fork can write its addition: that takes only
/// what the conversation shows. Where it cannot, or the history has to be condensed first, it is written at once.
#[tokio::test]
async fn the_merge_left_by_a_compaction_waits_for_the_next_note() {
    let shown = left(14);
    let (mut long, mut first) = (shown.clone(), shown.clone());
    long.running.history = "- a step was done and it was checked\n".repeat(800);
    first.running = RunningSummary::default();
    for (name, kept, mode, at_once) in [
        ("shown", &shown, SummaryMode::Smart, false),
        ("another mode", &shown, SummaryMode::Maintainer, true),
        ("to be condensed", &long, SummaryMode::Smart, true),
        ("no history yet", &first, SummaryMode::Smart, true),
    ] {
        let messages = conversation_after(kept);
        let (compactor, prep) = writing_from(&Model::new(0, usual), None, true, mode);
        assert_eq!(prep.stored(&point(&compactor, &messages)), at_once, "{name}");
    }
}

/// Either part that is let go while the fork is out leaves the other to go on by itself.
#[tokio::test(start_paused = true)]
async fn a_failed_fork_ahead_does_not_hold_up_the_history() {
    let model = Model::new(1_000, |piece, prompt| match piece {
        Piece::Both => Err(SummaryFailure::Failed("gone".into())),
        _ => usual(piece, prompt),
    });
    let messages = conversation_after(&left(14));
    let (compactor, prep) = writing_from(&model, Some(&messages), true, SummaryMode::Smart);
    assert!(prep.settled(&point(&compactor, &messages), 80_000, false));
    while model.out.lock().unwrap().0 > 0 || model.sent.lock().unwrap().is_empty() || prep.bills("s").is_empty() {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let held = prep.take(&point(&compactor, &messages)).await.expect("the history");
    assert!(held.note.is_none());
    assert_eq!(held.history.expect("written").kept.running.history, "- it began\n\nwhat was merged");
}
