//! What a compaction has written, through a session's own compactor: recaps, the running summary and the work note, in order,
//! at once, ahead of time, and where a model or a store fails.

use super::*;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use futures::future::BoxFuture;
use mixdog_agent::compact::compactor::{PlannedHandoff, SummaryConfig};
use mixdog_agent::compact::dropped::Redactor;
use mixdog_agent::compact::prep::{PrepLimits, PreparedSummary, SummaryPrep, SwapPoint};
use mixdog_agent::compact::recap::{Recap, RecapRow, RecapStore};
use mixdog_agent::env::SummarySpendLog;

/// `count` turns of about `tokens` tokens each, every message with its number.
pub(super) fn talk(from: usize, count: usize, tokens: usize) -> Vec<AgentMessage> {
    (from..from + count)
        .flat_map(|n| {
            let mut ask = AgentMessage::user(format!("ask{n} {}", "please look at this ".repeat(tokens / 8)));
            let mut answer = AgentMessage::assistant(format!("answer{n} {}", "it was looked at ".repeat(tokens / 8)), Vec::new());
            (ask.message_id, answer.message_id) = (Some(format!("u{n}")), Some(format!("a{n}")));
            [ask, answer]
        })
        .collect()
}

fn position(all: &[String], part: &str) -> usize {
    all.iter().position(|text| text.contains(part)).unwrap_or_else(|| panic!("no {part}"))
}

/// A plan for a window of 200,000 tokens that writes whatever leaves.
pub(super) fn planned(fork: Arc<dyn summary_run::ForkSource>, resolver: Arc<dyn summary_run::RouteResolver>, mode: summary_run::SummaryMode) -> PlannedHandoff {
    let config = SummaryConfig { mode, context_window: 200_000, token_calibration: 1.0, conversation_threshold_tokens: Some(1), ..SummaryConfig::default() };
    PlannedHandoff { fork, resolver, config }
}

/// A very long conversation compacted for the first time: its stretches are recapped oldest first, four at once with the note
/// among them, and merged as it goes; every message is told, in order.
#[tokio::test(start_paused = true)]
async fn a_first_compaction_of_a_long_conversation_recaps_oldest_first_four_at_once_and_merges_as_it_goes() {
    let model = Model::new(1_000, |piece, prompt| match piece {
        // What it was given, by the numbers alone.
        Piece::Merge => {
            let given = prompt.split_once("HISTORY TO MERGE:").unwrap().1.split_once("USER MESSAGES:").unwrap().0;
            let asked: Vec<&str> = given.split_whitespace().filter(|word| word.starts_with("ask") && word.len() > 3).collect();
            Ok(merged(&asked.join(" "), &[]))
        }
        Piece::Recap => {
            let told = prompt.split_once("Messages:\n\n").unwrap().1;
            let asked: Vec<&str> = told.split_whitespace().filter(|word| word.starts_with("ask")).collect();
            Ok(format!("key|fact\n{} {}", asked.join(" "), "was done ".repeat(550)))
        }
        _ => usual(piece, prompt),
    });
    let compactor = writing(&model, "openai", 1_000_000, false);
    let mut messages = vec![system("rules")];
    messages.extend(talk(0, 150, 2_000));
    messages.push(AgentMessage::user("and now?"));
    let started = tokio::time::Instant::now();
    let out = compactor.compact(request(&messages, true)).await.expect("compacts").messages;

    let recaps = model.asked(Piece::Recap);
    let firsts: Vec<usize> = recaps.iter().map(|prompt| position(&messages.iter().map(AgentMessage::text).collect::<Vec<_>>(), own_first(prompt))).collect();
    assert!(firsts.windows(2).all(|pair| pair[0] < pair[1]), "oldest first: {firsts:?}");
    assert_eq!(model.out.lock().unwrap().1, 4, "at once");
    let sent: Vec<Piece> = model.sent.lock().unwrap().iter().map(|(piece, ..)| *piece).collect();
    let (merge, last) = (sent.iter().position(|p| *p == Piece::Merge).unwrap(), sent.iter().rposition(|p| *p == Piece::Recap).unwrap());
    assert!(merge < last, "merged as it goes: {sent:?}");
    assert!(started.elapsed() < Duration::from_secs(sent.len() as u64 / 4 + 12), "{:?} for {}", started.elapsed(), sent.len());

    let kept = Kept::of(summary_of(&out));
    let mut told: Vec<&str> = kept.running.history.split_whitespace().collect();
    told.extend(kept.recaps.iter().flat_map(|held| held.recap.text.split_whitespace()).filter(|word| word.starts_with("ask")));
    let gone = 150 - out.iter().filter(|m| m.role() == Role::User && m.text().starts_with("ask")).count();
    assert_eq!(told, (0..gone).map(|n| format!("ask{n}")).collect::<Vec<_>>(), "each request once and in order");
    let tokens: u64 = kept.recaps.iter().map(|held| mixdog_js::token_estimate::estimate_tokens(&held.recap.text)).sum();
    assert!((12_000..=28_000).contains(&tokens), "{tokens}");
    assert_eq!(kept.note, "what was found out");
}

/// The words the stretch of a recap's request begins with.
fn own_first(prompt: &str) -> &str {
    prompt.split_once("Messages:\n\n").unwrap().1.split_whitespace().nth(1).unwrap()
}

/// A stop in the middle leaves the conversation as it was: nothing more is sent, and what was answered stays billed.
#[tokio::test(start_paused = true)]
async fn a_stop_ends_the_writing_and_keeps_what_it_spent() {
    let model = Model::new(1_000, usual);
    let compactor = writing(&model, "openai", 1_000_000, false);
    let messages = talk(0, 60, 2_000);
    let spent = SummarySpendLog::default();
    let pass = compactor.compact(CompactRequest { spent: Some(&spent), ..request(&messages, true) });
    assert!(tokio::time::timeout(Duration::from_millis(2_500), pass).await.is_err(), "stopped while it writes");
    let sent = model.sent.lock().unwrap().len();
    assert_eq!(model.out.lock().unwrap().0, 0, "no request goes on");
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(model.sent.lock().unwrap().len(), sent);
    assert_eq!(spent.take().len(), sent - 4, "every answered request, and none of the four that were out");
}

/// A stretch no route could recap, or told no shorter than it is, is asked for once more and then stands in as quotes, never as
/// all of its text; the pass goes on.
#[tokio::test]
async fn a_recap_that_cannot_be_made_leaves_the_ends_of_its_messages() {
    use mixdog_js::token_estimate::estimate_tokens;
    for bad in ["I would rather not".to_owned(), format!("key|fact\n{}", "the same again ".repeat(900))] {
        let model = Model::new(0, move |piece, prompt| match piece {
            Piece::Recap if own_first(prompt) == "ask2" => Ok(bad.clone()),
            _ => usual(piece, prompt),
        });
        let compactor = writing(&model, "openai", 200_000, false);
        let messages = talk(0, 12, 1_600);
        let out = compactor.compact(request(&messages, false)).await.expect("compacts").messages;
        let kept = Kept::of(summary_of(&out));
        assert!(kept.recaps[0].recap.text.starts_with("recap of "));
        let words = &kept.recaps.iter().find(|held| held.recap.text.contains("ask2 ")).expect("told").recap.text;
        assert!(words.starts_with("USER: ask2 ") && words.contains("\n\nASSISTANT: answer2 ") && words.matches(" chars omitted]").count() == 2, "{words}");
        let source = estimate_tokens(&messages[4].text()) + estimate_tokens(&messages[5].text());
        assert!(estimate_tokens(words) <= source * 6 / 10, "{} of {source}", estimate_tokens(words));
        assert_eq!(model.asked(Piece::Recap).iter().filter(|prompt| own_first(prompt) == "ask2").count(), 4, "on each route and once more");
    }
}

/// A pass once the provider has refused the conversation as too long: it goes on where no model is reached.
fn overflowed(messages: &[AgentMessage]) -> CompactRequest<'_> {
    CompactRequest { trigger: CompactTrigger::Reactive, ..request(messages, false) }
}

/// A merge no route could write, or none whole, leaves the running summary as it was and what the user said unread; the next
/// compaction reads it, for the rules, though the recaps it stands in are bytes of the last one by then.
#[tokio::test]
async fn a_failed_merge_loses_nothing_and_is_made_up_for_by_the_next_compaction() {
    let half = r#"RULES:
ADD: {"quote":"never touch prod","scope":"servers"}"#;
    for answer in [None, Some("HISTORY:\nwhat was merged\nEND"), Some(half)] {
        failed_merge(answer).await;
    }
}

async fn failed_merge(answer: Option<&'static str>) {
    let down = Arc::new(AtomicBool::new(true));
    let model = Model::new(0, {
        let down = down.clone();
        move |piece, prompt| match piece {
            Piece::Merge if down.load(Ordering::SeqCst) => answer.map(str::to_owned).ok_or_else(|| SummaryFailure::NextRoute("overloaded".into())),
            Piece::Merge if prompt.contains("never touch prod") => Ok(merged("", &[r#"ADD: {"quote":"never touch prod","scope":"servers"}"#])),
            _ => usual(piece, prompt),
        }
    });
    let compactor = writing(&model, "openai", 200_000, false);
    let mut messages = vec![AgentMessage::user("never touch prod"), AgentMessage::assistant("I will not", Vec::new())];
    messages.extend(talk(0, 8, 1_600));
    let first = compactor.compact(overflowed(&messages)).await.expect("goes on without a merge").messages;
    let kept = Kept::of(summary_of(&first));
    assert!(kept.running.rules.is_empty() && kept.render().contains("never touch prod"), "{}", kept.render());

    down.store(false, Ordering::SeqCst);
    let mut messages = stored(&first);
    messages.extend(talk(8, 3, 1_600));
    let second = compactor.compact(request(&messages, false)).await.expect("compacts").messages;
    let next = Kept::of(summary_of(&second));
    assert_eq!(next.running.rules.iter().map(|rule| (rule.quote.as_str(), rule.scope.as_str())).collect::<Vec<_>>(), [("never touch prod", "servers")]);
    assert!(next.recaps.iter().all(|held| held.unread.is_empty()));
    assert_eq!(next.recaps[..kept.recaps.len()].iter().map(|h| &h.recap).collect::<Vec<_>>(), kept.recaps.iter().map(|h| &h.recap).collect::<Vec<_>>());
}

/// While the conversation fits, one no model is reached for stays as it is, also where the first recaps were written already: the
/// compaction fails, whoever asked for it. One the provider refused as too long, or that fits no more, goes on with quotes.
#[tokio::test]
async fn a_conversation_that_fits_is_not_compacted_without_a_model() {
    for answered in [0, 3] {
        let recaps = Arc::new(AtomicUsize::new(0));
        let model = Model::new(0, {
            let recaps = recaps.clone();
            move |piece, prompt| match piece {
                Piece::Recap if recaps.fetch_add(1, Ordering::SeqCst) < answered => usual(piece, prompt),
                _ => Err(SummaryFailure::NextRoute("overloaded".into())),
            }
        });
        let (compactor, prep) = preparing(&model);
        let (fitting, too_long) = (talk(0, 14, 1_600), talk(0, 140, 1_600));
        for (messages, trigger, goes_on) in [
            (&fitting, CompactTrigger::Auto, false),
            (&fitting, CompactTrigger::AutoClear, false),
            (&fitting, CompactTrigger::Reactive, true),
            (&too_long, CompactTrigger::Auto, true),
        ] {
            recaps.store(0, Ordering::SeqCst);
            let sent = model.sent.lock().unwrap().len();
            let out = compactor.compact(CompactRequest { trigger: trigger.clone(), ..request(messages, false) }).await;
            assert_eq!((out.is_ok(), prep.unreached()), (goes_on, !goes_on), "{answered} {trigger:?}");
            match out {
                Err(error) => {
                    assert!(matches!(&error, CompactError::RouteFailed(text, _) if text.starts_with("overloaded")), "{error:?}");
                    assert!(model.sent.lock().unwrap().len() - sent <= 16, "nothing more is asked for");
                }
                Ok(out) => assert!(summary_of(&out.messages).text().contains("USER: ask3 "), "{answered} {trigger:?}"),
            }
        }
    }
}

/// After a compaction that reached no model the next waits for the conversation to grow, never past the limit, or to change or move
/// to another model; a compaction by rules alone ends the wait too, and writing ahead that is switched off does not.
#[tokio::test]
async fn a_compaction_that_reached_no_model_waits_for_the_next_occasion() {
    let (compactor, prep) = preparing(&Model::new(0, usual));
    let here = point(&compactor, &[]);
    for (at, boundary, until) in [(100_000, 200_000, 125_000), (100_000, 120_000, 110_000), (199_000, 200_000, 200_000)] {
        prep.wait(&here, at, boundary);
        assert!(prep.waits(&here, at) && prep.waits(&here, until - 1) && !prep.waits(&here, until), "{at} of {boundary}");
        assert!(!prep.waits(&SwapPoint { model: "another", ..point(&compactor, &[]) }, at));
    }
    prep.wait(&here, 200_000, 200_000);
    assert!(!prep.waits(&here, 200_000), "at the limit every request tries");

    prep.wait(&here, 100_000, 200_000);
    prep.switched_off("s", false);
    assert!(prep.waits(&here, 100_000));
    prep.cancel("s", "prefix_changed");
    assert!(!prep.waits(&here, 100_000));

    let (mut compactor, prep) = (writing(&Model::new(0, usual), "openai", 200_000, false), Arc::new(SummaryPrep::new()));
    compactor.summary = Some(Arc::new(NeedsNone(prep.clone())));
    prep.wait(&here, 100_000, 200_000);
    let messages: Vec<AgentMessage> = (0..40).flat_map(|n| ran(&format!("c{n}"), &"row ".repeat(3_000))).collect();
    let out = compactor.compact(CompactRequest { active_turn: true, ..request(&messages, true) }).await.expect("by rules");
    assert!(out.messages.len() < messages.len() && out.summary_ms.is_none() && !prep.waits(&here, 100_000));
}

/// A source no pass drops enough for.
struct NeedsNone(Arc<SummaryPrep>);

#[async_trait]
impl HandoffSource for NeedsNone {
    fn triggered(&self, _: u64) -> bool {
        false
    }
    async fn write(&self, _: Work<'_>) -> Result<Handoff, CompactError> {
        panic!("nothing is to be written")
    }
    fn summary_prep(&self) -> Option<Arc<SummaryPrep>> {
        Some(self.0.clone())
    }
}

/// A provider over its limit is asked once; every other request goes to the next route at once. The answer of a route is
/// billed under it.
#[tokio::test]
async fn a_provider_over_its_limit_leaves_all_the_writing_to_the_next_route() {
    struct Over(Arc<Model>);
    #[async_trait]
    impl SummarySender for Over {
        async fn send(&self, _: &str, _: &str, _: &SummaryCall) -> Result<SummaryResponse, SummaryFailure> {
            self.0.answer(Piece::Note, "refused", "over").await
        }
    }
    struct Ladder(Arc<Model>);
    #[async_trait]
    impl summary_run::RouteResolver for Ladder {
        async fn resolve(&self, step: summary_run::RouteStep) -> Result<Option<summary_run::SummaryRoute>, SummaryFailure> {
            let route = Routes(self.0.clone(), 200_000).resolve(step).await?;
            Ok(route.map(|route| match step {
                summary_run::RouteStep::Maintainer => summary_run::SummaryRoute { sender: Arc::new(Over(self.0.clone())), ..route },
                _ => route,
            }))
        }
    }
    let model = Model::new(0, |piece, prompt| if prompt == "refused" { Err(SummaryFailure::NextRoute("quota".into())) } else { usual(piece, prompt) });
    let mut compactor = writing(&model, "openai", 200_000, false);
    let (fork, routes) = (Arc::new(Fork(model.clone(), false)), Arc::new(Ladder(model.clone())));
    compactor.summary = Some(Arc::new(planned(fork, routes, summary_run::SummaryMode::default())));
    let spent = SummarySpendLog::default();
    let messages = talk(0, 20, 1_600);
    let output = compactor.compact(CompactRequest { spent: Some(&spent), ..request(&messages, false) }).await.expect("the lighter model writes it");
    let models: Vec<String> = model.sent.lock().unwrap().iter().map(|(.., model)| model.clone()).collect();
    assert!(models.iter().filter(|model| *model == "over").count() <= 4, "asked by those that were out already alone: {models:?}");
    let answered = models.iter().filter(|model| *model == "lighter").count();
    assert_eq!(output.summary_route.as_ref().map(|route| route.step), Some("lighter"));
    let spends = spent.take();
    assert_eq!(spends.len(), answered);
    assert!(spends.iter().all(|spend| spend.route.as_ref().is_some_and(|route| route.step == "lighter" && !route.forked)));
    assert_eq!(output.usage.map(|usage| usage.output_tokens), Some(10 * answered as u64), "the divider's usage is all of it");
}

/// An answer the output limit cut is asked for once more, shorter; the note comes from the fork of the warm request.
#[tokio::test]
async fn a_cut_answer_is_asked_for_again_shorter_and_a_warm_session_forks_its_note() {
    let model = Model::new(0, |piece, prompt| match piece {
        Piece::Recap if !prompt.contains("The answer was cut off. Start again, shorter.") => Ok("key|fact\nhalf a rec<cut>".to_owned()),
        _ => usual(piece, prompt),
    });
    let compactor = writing(&model, "openai", 200_000, true);
    let messages = talk(0, 10, 1_600);
    let output = compactor.compact(request(&messages, false)).await.expect("compacts");
    let kept = Kept::of(summary_of(&output.messages));
    assert!(!kept.recaps.is_empty() && kept.recaps.iter().all(|held| held.recap.text.starts_with("recap of ")), "{kept:?}");
    assert_eq!(model.asked(Piece::Note), ["forked"]);
    assert!(output.summary_route.is_some_and(|route| route.forked && route.step == "session"));
}

/// The session's own model forks its warm request where it is the one asked, and after a Maintainer that could not.
#[tokio::test]
async fn a_note_of_the_sessions_own_model_forks_its_warm_request_in_every_mode() {
    use summary_run::SummaryMode;
    for (mode, asked) in [(SummaryMode::Session, 1), (SummaryMode::Maintainer, 2)] {
        let model = Model::new(0, |piece, prompt| match piece {
            Piece::Note if prompt != "forked" => Err(SummaryFailure::NextRoute("quota".into())),
            _ => usual(piece, prompt),
        });
        let mut compactor = writing(&model, "openai", 200_000, true);
        compactor.summary = Some(Arc::new(planned(Arc::new(Fork(model.clone(), true)), Arc::new(Routes(model.clone(), 200_000)), mode)));
        let output = compactor.compact(request(&talk(0, 2, 1_600), false)).await.expect("compacts");
        assert!(output.summary_route.is_some_and(|route| route.forked), "{mode:?}");
        let notes = model.asked(Piece::Note);
        assert_eq!((notes.len(), notes.last().map(String::as_str)), (asked, Some("forked")), "{mode:?}");
    }
}

/// A message longer than any route takes in one request is recapped in parts, and read for rules in parts.
#[tokio::test]
async fn a_message_no_route_has_room_for_is_recapped_in_parts() {
    let model = Model::new(0, |piece, prompt| match piece {
        Piece::Merge if prompt.contains("never touch prod") => Ok(merged("m", &[r#"ADD: {"quote":"never touch prod","scope":"servers"}"#])),
        _ => usual(piece, prompt),
    });
    // The routes hold 200,000 tokens.
    let compactor = writing(&model, "openai", 1_000_000, false);
    let long = format!("first {}never touch prod", "a long pasted log line\n".repeat(60_000));
    let mut messages = vec![AgentMessage::user(long), AgentMessage::assistant("read", Vec::new())];
    messages.extend(talk(0, 6, 1_600));
    let out = compactor.compact(request(&messages, false)).await.expect("compacts").messages;
    let kept = Kept::of(summary_of(&out));
    assert!(model.asked(Piece::Recap).len() > 2 && model.asked(Piece::Recap).iter().all(|prompt| prompt.len() < 800_000));
    assert_eq!(kept.running.rules.iter().map(|rule| rule.quote.as_str()).collect::<Vec<_>>(), ["never touch prod"]);
}

/// A message cut for its length is read for rules as a whole: one the cut falls in is found, and the second part of its recap
/// still shows what stands before it.
#[tokio::test]
async fn a_rule_the_cut_falls_in_is_found() {
    let model = Model::new(0, |piece, prompt| match piece {
        Piece::Merge if prompt.contains("never touch prod") => Ok(merged("m", &[r#"ADD: {"quote":"never touch prod","scope":"servers"}"#])),
        _ => usual(piece, prompt),
    });
    let compactor = writing(&model, "openai", 1_000_000, false);
    let pad = "log line, ".repeat(90_000);
    let mut messages = vec![AgentMessage::user(format!("{pad}never touch prod{pad}")), AgentMessage::assistant("read", Vec::new())];
    messages.extend(talk(0, 6, 1_600));
    let out = compactor.compact(request(&messages, false)).await.expect("compacts").messages;
    assert_eq!(Kept::of(summary_of(&out)).running.rules.len(), 1);
    assert!(model.asked(Piece::Recap).iter().any(|prompt| prompt.starts_with("Before this stretch") && prompt.len() > 100_000));
}

/// More unread words than one merge reads, behind a stretch already read, are read all the same.
#[tokio::test(start_paused = true)]
async fn a_long_message_behind_a_stretch_already_read_is_read_and_the_merges_end() {
    let model = Model::new(1, |piece, prompt| match piece {
        Piece::Merge if prompt.contains("never touch prod") => Ok(merged("m", &[r#"ADD: {"quote":"never touch prod","scope":"servers"}"#])),
        _ => usual(piece, prompt),
    });
    let compactor = writing(&model, "openai", 200_000, false);
    let mut messages = talk(0, 3, 1_600);
    messages.extend([AgentMessage::user(format!("never touch prod {}", "pasted ".repeat(17_000))), AgentMessage::assistant("read", Vec::new())]);
    messages.extend(talk(3, 6, 1_600));
    let pass = tokio::time::timeout(Duration::from_secs(60), compactor.compact(request(&messages, false)));
    let out = pass.await.expect("it ends").expect("compacts").messages;
    let kept = Kept::of(summary_of(&out));
    assert_eq!(kept.running.rules.len(), 1);
    assert!(kept.recaps.iter().all(|held| held.unread.is_empty()));
    let merges = model.asked(Piece::Merge);
    assert!(merges.len() <= 4 && merges.iter().all(|prompt| prompt.contains("There is no history to merge this time")), "{}", merges.len());
}

/// A permission taken back in words no merge could read yet does not stand alone: the words stay beside it, whatever recap the
/// memory has of them, and end it once a merge reads them. An answer to a question counts, also with no other message to recap.
#[tokio::test]
async fn what_no_merge_has_read_stays_word_for_word() {
    let down = Arc::new(AtomicBool::new(true));
    let model = Model::new(0, {
        let down = down.clone();
        move |piece, prompt| match piece {
            Piece::Merge if down.load(Ordering::SeqCst) => Err(SummaryFailure::NextRoute("overloaded".into())),
            Piece::Merge if prompt.contains("no more pushing") => {
                Ok(merged("m", &[r#"REMOVE: {"quote":"push  whenever you like","scope":"git","evidence":"no more pushing"}"#]))
            }
            Piece::Merge if prompt.contains("push whenever you like") => Ok(merged("m", &[r#"ADD: {"quote":"push whenever you like","scope":"git"}"#])),
            _ => usual(piece, prompt),
        }
    });
    let compactor = writing(&model, "openai", 200_000, false);
    let rules = |messages: &[AgentMessage]| Kept::of(summary_of(messages)).running.rules.len();
    // Nothing said before the newest turns but the answer.
    let mut messages = vec![
        AgentMessage::assistant("", vec![call("q", "ask_user", json!({ "question": "May I push?" }))]),
        AgentMessage::tool_text("q", "push whenever you like", ToolKind::Normal),
    ];
    messages.extend(talk(0, 5, 1_600));
    messages.extend((0..10).flat_map(|n| ran(&format!("r{n}"), "ok")));
    let first = compactor.compact(overflowed(&messages)).await.expect("compacts").messages;
    assert!(rules(&first) == 0 && summary_of(&first).text().contains("USER: push whenever you like"), "{}", summary_of(&first).text());
    down.store(false, Ordering::SeqCst);
    let mut messages = stored(&first);
    messages.extend(talk(5, 5, 1_600));
    let second = compactor.compact(request(&messages, false)).await.expect("compacts").messages;
    assert_eq!(rules(&second), 1);

    down.store(true, Ordering::SeqCst);
    let mut messages = stored(&second);
    messages.extend([AgentMessage::user("no more pushing"), AgentMessage::assistant("understood", Vec::new())]);
    messages.extend(talk(10, 6, 1_600));
    let third = compactor.compact(overflowed(&messages)).await.expect("compacts").messages;
    assert!(rules(&third) == 1 && texts(&third).iter().any(|text| text.contains("no more pushing")), "{:?}", texts(&third));
    down.store(false, Ordering::SeqCst);
    let mut messages = stored(&third);
    messages.extend(talk(16, 1, 1_600));
    let fourth = compactor.compact(request(&messages, false)).await.expect("compacts").messages;
    assert_eq!(rules(&fourth), 0);
}

/// Only what a person said is the user's: what the runtime wrote is in no recap and gives no rule.
#[tokio::test]
async fn what_the_runtime_wrote_is_not_the_users() {
    let model = Model::new(0, usual);
    let compactor = writing(&model, "openai", 200_000, false);
    let mut messages = vec![AgentMessage::user("start")];
    for source in [Source::Hook, Source::SkillContext, Source::SkillSelection, Source::TurnLimit, Source::GoalContinuation, Source::ContentFilterRecovery] {
        messages.extend([AgentMessage::sourced(source, "written by the runtime"), AgentMessage::assistant("yes", Vec::new())]);
    }
    messages.extend(talk(0, 8, 1_600));
    compactor.compact(request(&messages, false)).await.expect("compacts");
    let asked = [model.asked(Piece::Recap), model.asked(Piece::Merge)].concat();
    assert!(asked.len() > 1 && !asked.iter().any(|prompt| prompt.contains("written by the runtime")));
}

/// A long attachment is cut with word of it and of the file that holds the whole.
#[tokio::test]
async fn a_long_attachment_is_cut_with_word_of_where_the_whole_is() {
    use mixdog_agent::compact::text_utils::StoredText;
    use mixdog_core_api::domain::provider::{BinarySource, ContentPart};
    struct Pasted;
    impl mixdog_agent::compact::estimate::MediaMeter for Pasted {
        fn part(&self, _: &ContentPart) -> mixdog_agent::compact::estimate::PartMeter {
            mixdog_agent::compact::estimate::PartMeter { text: String::new(), tokens: 100 }
        }
    }
    #[async_trait]
    impl AttachmentSeam for Pasted {
        async fn reference_media(&self, message: &AgentMessage) -> AgentMessage {
            message.clone()
        }
        fn has_referencable_media(&self, _: &AgentMessage) -> bool {
            false
        }
        fn attachment_tokens(&self, _: &AgentMessage) -> u64 {
            0
        }
        async fn stored_text(&self, _: &ContentPart) -> Result<Option<StoredText>, String> {
            Ok(Some(StoredText::Text("pasted text ".repeat(5_000))))
        }
        async fn stored_path(&self, _: &ContentPart) -> Option<String> {
            Some("/files/notes.txt".into())
        }
    }
    let row = json!({ "role": "user", "content": [{ "type": "text", "text": "read this" }] });
    let mut attached = mixdog_agent::message_row::message_of(&row).unwrap();
    let Content::Parts(given) = &mut attached.message.content else { panic!("parts") };
    given.push(ContentPart::File {
        source: BinarySource::AttachmentRef("ab".repeat(32)),
        mime_type: "text/plain".into(),
        filename: Some("notes.txt".into()),
        text: Some(Default::default()),
    });
    let model = Model::new(0, usual);
    let mut compactor = writing(&model, "openai", 200_000, false);
    parts(&mut compactor).attachments = Arc::new(Pasted);
    parts(&mut compactor).media = Arc::new(Pasted);
    let mut messages = vec![attached, AgentMessage::assistant("read", Vec::new())];
    messages.extend(talk(0, 6, 1_600));
    compactor.compact(request(&messages, false)).await.expect("compacts");
    let told = &model.asked(Piece::Recap)[0];
    assert!(told.contains("[36000 chars omitted]") && told.contains("whole: /files/notes.txt"), "{}", told.len());
}

/// A fork that is too large, or answered with a call, leaves its route the request of its own.
#[tokio::test]
async fn a_failed_fork_leaves_its_route_its_own_request() {
    let model = Model::new(0, |piece, prompt| match piece {
        Piece::Note if prompt == "forked" => Err(SummaryFailure::Overflow("too long".into())),
        _ => usual(piece, prompt),
    });
    let mut compactor = writing(&model, "openai", 200_000, true);
    let (fork, routes) = (Arc::new(Fork(model.clone(), true)), Arc::new(Routes(model.clone(), 200_000)));
    compactor.summary = Some(Arc::new(planned(fork, routes, summary_run::SummaryMode::Session)));
    let output = compactor.compact(request(&talk(0, 2, 1_600), false)).await.expect("compacts");
    assert!(output.summary_route.is_some_and(|route| !route.forked && route.step == "session"));
    assert_eq!(model.asked(Piece::Note).len(), 2);
}

/// Nothing but a note is written for a conversation whose text all stays, as a sub-agent's short one.
#[tokio::test]
async fn a_short_conversation_needs_no_recap() {
    let model = Model::new(0, usual);
    let compactor = writing(&model, "openai", 200_000, false);
    let mut messages = vec![AgentMessage::user("fix the parser")];
    for n in 0..40 {
        messages.extend(ran(&format!("c{n}"), &"row ".repeat(3_000)));
    }
    let out = compactor.compact(CompactRequest { active_turn: true, ..request(&messages, true) }).await.expect("compacts").messages;
    assert_eq!(model.sent.lock().unwrap().iter().map(|(piece, ..)| *piece).collect::<Vec<_>>(), [Piece::Note]);
    assert_eq!(call_ids(&out).len(), 10);
    assert!(texts(&out).contains(&"fix the parser".to_owned()));
}

/// A summary of 1.5.10 becomes the running history, none of it a rule; what this version writes is a summary to 1.5.10 too.
#[tokio::test]
async fn a_conversation_1_5_10_compacted_goes_on_and_it_still_reads_what_is_written_now() {
    let old = "A previous model worked on this task and produced the compacted handoff summary below. Build on the work already done.\nmessages=9 sha256=00 roles=user:9\n\n## Constraints & Preferences\n- user: \"push whenever you like\"";
    let model = Model::new(0, usual);
    let compactor = writing(&model, "openai", 200_000, false);
    let mut messages = vec![AgentMessage::sourced(Source::CompactSummary, old), mixdog_agent::compact::messages::context_ack_message()];
    messages.extend(talk(0, 10, 1_600));
    let out = compactor.compact(request(&messages, false)).await.expect("compacts").messages;
    let kept = Kept::of(summary_of(&out));
    assert_eq!((kept.running.history.as_str(), kept.running.rules.len()), ("## Constraints & Preferences\n- user: \"push whenever you like\"", 0));
    let row = mixdog_agent::message_row::row_of(summary_of(&out));
    let text = row["content"].as_str().unwrap();
    assert!(text.starts_with("A previous model worked on this task and produced the compacted handoff summary below."), "{text}");
    let header = text.lines().nth(1).unwrap();
    assert!(header.starts_with("messages=") && header.contains(" sha256=") && row["meta"]["source"] == "compact-summary", "{row}");
}

/// A conversation 1.5.10 compacted, whose summary is `lines` lines long, and that summary.
fn long_history(lines: usize) -> (Vec<AgentMessage>, String) {
    let history: Vec<String> = (0..lines).map(|n| format!("- step {n} was done and it was checked")).collect();
    let history = history.join("\n");
    let old = format!("A previous model worked on this task and produced the compacted handoff summary below.\nmessages=9 sha256=00 roles=user:9\n\n{history}");
    let mut messages = vec![AgentMessage::sourced(Source::CompactSummary, old), mixdog_agent::compact::messages::context_ack_message()];
    messages.extend(talk(0, 8, 1_600));
    (messages, history)
}

/// Whether the lines of `next` are lines of `history` in their order, its newest 900 tokens at the least all among them.
fn is_left_of(next: &str, history: &str) -> bool {
    let mut lines = history.lines();
    let newest = history.char_indices().rev().map(|(at, _)| at).find(|at| mixdog_js::token_estimate::estimate_tokens(&history[*at..]) >= 900).unwrap();
    next.lines().all(|line| lines.any(|held| held == line)) && next.ends_with(&history[newest..])
}

/// A history too long to stand loses only units the model names, none of its newest. A reply that is refused, cut off or names
/// too few leaves every byte of it, fails nothing, is asked for once in a compaction, and again in the next.
#[tokio::test]
async fn a_condensing_leaves_out_units_or_nothing() {
    use mixdog_js::token_estimate::estimate_tokens;
    let (messages, history) = long_history(700);
    assert!((6_001..9_000).contains(&estimate_tokens(&history)), "{}", estimate_tokens(&history));
    for bad in ["I would rather not\nEND", "DROP: 1-200", "<cut>", "DROP: 1-3\nEND", "DROP: 900-9999\nEND"] {
        let down = Arc::new(AtomicBool::new(true));
        let model = Model::new(0, {
            let down = down.clone();
            move |piece, prompt| match piece {
                Piece::Condense if down.load(Ordering::SeqCst) => Ok(bad.to_owned()),
                _ => usual(piece, prompt),
            }
        });
        let compactor = writing(&model, "openai", 200_000, false);
        let first = compactor.compact(request(&messages, false)).await.expect("goes on without it").messages;
        let kept = Kept::of(summary_of(&first));
        assert!(kept.running.history == history && !kept.recaps.is_empty(), "{bad}");
        let asked = model.asked(Piece::Condense);
        let requests: std::collections::HashSet<&str> = asked.iter().map(|prompt| prompt.split("\n\nThe answer was cut off.").next().unwrap()).collect();
        assert!(requests.len() == 1 && asked.len() <= 6, "{bad}: once on each route, {}", asked.len());

        down.store(false, Ordering::SeqCst);
        let mut messages = stored(&first);
        messages.extend(talk(8, 1, 1_600));
        let second = compactor.compact(request(&messages, false)).await.expect("compacts").messages;
        let next = Kept::of(summary_of(&second)).running.history;
        assert!(is_left_of(&next, &history) && (3_900..=6_000).contains(&estimate_tokens(&next)), "{}", estimate_tokens(&next));
    }
}

/// A history far over its share is brought down oldest first, what one step left and the units after it by the next; a step that
/// is refused ends it, and leaves what it was asked of and all that follows.
#[tokio::test]
async fn a_very_long_history_is_condensed_step_by_step_up_to_a_refusal() {
    use mixdog_js::token_estimate::estimate_tokens;
    let (messages, history) = long_history(4_000);
    for refused in [false, true] {
        let model = Model::new(0, move |piece, prompt| match piece {
            Piece::Condense if refused && prompt.contains("- step 1500 ") => Ok("I would rather not\nEND".to_owned()),
            _ => usual(piece, prompt),
        });
        let compactor = writing(&model, "openai", 200_000, false);
        let out = compactor.compact(request(&messages, false)).await.expect("compacts").messages;
        let next = Kept::of(summary_of(&out)).running.history;
        let asked = model.asked(Piece::Condense);
        let sent: Vec<String> = asked.iter().map(|prompt| to_condense(prompt).0.join("\n")).collect();
        assert!(sent.len() > 5 && sent.iter().all(|units| estimate_tokens(units) <= 6_000), "{}", sent.len());
        assert!(is_left_of(&next, &history));
        if refused {
            assert!(next.starts_with(sent.last().unwrap()) && next.len() < history.len());
            assert!(!next.contains("- step 0 ") && next.ends_with(&history[history.find("- step 1500 ").unwrap()..]));
        } else {
            assert!((3_900..=6_000).contains(&estimate_tokens(&next)), "{}", estimate_tokens(&next));
        }
    }
}

/// Before the next recaps are merged into it a history over its share is condensed, and one that cannot be takes no more: the
/// recaps stay, and what the user said in them is read for rules all the same.
#[tokio::test]
async fn a_history_is_condensed_before_it_grows_or_does_not_grow() {
    for refused in [false, true] {
        let model = Model::new(0, move |piece, prompt| match piece {
            Piece::Recap => Ok(format!("key|fact\n{}", "was done ".repeat(800))),
            Piece::Condense if refused => Ok("I would rather not\nEND".to_owned()),
            _ => usual(piece, prompt),
        });
        let compactor = writing(&model, "openai", 200_000, false);
        let (mut messages, history) = long_history(520);
        messages.extend(talk(8, 18, 1_600));
        let kept = Kept::of(summary_of(&compactor.compact(request(&messages, false)).await.expect("compacts").messages));
        assert!(!model.asked(Piece::Condense).is_empty() && kept.recaps.iter().all(|held| held.unread.is_empty()));
        if refused {
            assert!(kept.running.history == history && additions(&model) == 0 && recap_tokens(&kept) > 28_000, "{}", recap_tokens(&kept));
        } else {
            let before = kept.running.history.strip_suffix("\n\nwhat was merged").expect("added after it");
            assert!(is_left_of(before, &history) && !before.contains("- step 0 ") && recap_tokens(&kept) <= 28_000);
            let added = model.asked(Piece::Merge).into_iter().find(|prompt| !prompt.contains("There is no history to merge this time"));
            assert!(added.is_some_and(|prompt| prompt.contains(before)), "condensed first");
        }
    }
}

/// A history a little over its share is condensed in the background: a compaction that comes meanwhile does not wait for it, and
/// takes the history whole. One further over is waited for.
#[tokio::test(start_paused = true)]
async fn a_condensing_under_way_holds_no_one_up() {
    let model = Model::new(60_000, usual);
    let (compactor, prep) = preparing(&model);
    let (messages, history) = long_history(520);
    let out = compactor.compact(request(&messages, false)).await.expect("compacts").messages;
    assert!(model.asked(Piece::Condense).is_empty(), "not needed");
    let messages = stored(&out);
    assert!(prep.stored(&point(&compactor, &messages)));
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!((model.asked(Piece::Condense).len(), model.out.lock().unwrap().0), (1, 1));
    let waited = tokio::time::Instant::now();
    let held = prep.take_history(&point(&compactor, &messages)).await.and_then(|held| held.history).expect("as it was");
    assert!(waited.elapsed() < Duration::from_secs(1), "{:?}", waited.elapsed());
    assert_eq!((held.kept.running.history, model.out.lock().unwrap().0), (history, 0));

    let (messages, history) = long_history(700);
    let prep = ahead(&compactor, &messages).await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    let held = prep.take_history(&point(&compactor, &messages)).await.and_then(|held| held.history).expect("condensed").kept.running.history;
    assert!(is_left_of(&held, &history) && mixdog_js::token_estimate::estimate_tokens(&held) <= 6_000);
}

/// In a window too small for every part the parts give way and the request in progress and the rules do not; where even those
/// do not fit the compaction fails and nothing is written.
#[tokio::test]
async fn a_small_window_shrinks_the_parts_and_never_the_request() {
    let model = Model::new(0, |piece, prompt| match piece {
        Piece::Merge => Ok(merged("short", &[r#"ADD: {"quote":"keep the api as it is","scope":"api"}"#])),
        _ => usual(piece, prompt),
    });
    let compactor = writing(&model, "openai", 32_000, false);
    let mut messages = vec![AgentMessage::user("keep the api as it is"), AgentMessage::assistant("yes", Vec::new())];
    messages.extend(talk(0, 12, 1_600));
    let last = "the request in progress ".repeat(300);
    messages.push(AgentMessage::user(last.as_str()));
    let out = compactor.compact(CompactRequest { budget_tokens: 8_000, ..request(&messages, true) }).await.expect("compacts").messages;
    let kept = Kept::of(summary_of(&out));
    assert_eq!(kept.running.rules.len(), 1);
    assert_eq!(out.last().map(AgentMessage::text), Some(last));
    let recaps: u64 = kept.recaps.iter().map(|held| mixdog_js::token_estimate::estimate_tokens(&held.recap.text)).sum();
    assert!(recaps < 12_000 && compactor.estimate_tokens(&out) < 26_000, "{recaps} of {}", compactor.estimate_tokens(&out));

    let sent = model.sent.lock().unwrap().len();
    messages.push(AgentMessage::user("word ".repeat(60_000)));
    assert!(compactor.compact(request(&messages, false)).await.is_err());
    assert_eq!(model.sent.lock().unwrap().len(), sent, "nothing is paid for");
}

/// Parts of the size a large window gives them are merged down to those of a small one, on its own, on the user's command and
/// before a switch of the model; where even the merged ones leave no room it is refused before anything is paid for.
#[tokio::test]
async fn full_parts_are_merged_down_in_a_smaller_window() {
    use mixdog_js::token_estimate::estimate_tokens;
    let model = Model::new(0, |piece, prompt| match piece {
        Piece::Recap => Ok(format!("key|fact\n{}", "was done ".repeat(estimate_tokens(prompt.split_once("Messages:\n\n").unwrap().1) as usize / 4))),
        Piece::Merge if !prompt.contains("The addition takes at most 1500 tokens,") => Ok(merged(&"- merged once more\n".repeat(100), &[])),
        Piece::Merge => {
            let rule = [r#"ADD: {"quote":"never push without asking","scope":"git"}"#];
            Ok(merged(&"- merged history and more of it\n".repeat(500), if prompt.contains("RULES IN FORCE:\n{") { &[] } else { &rule }))
        }
        Piece::Note => Ok("found out ".repeat(600)),
        Piece::Condense | Piece::Both => usual(piece, prompt),
    });
    let mut messages = vec![AgentMessage::user("never push without asking"), AgentMessage::assistant("understood", Vec::new())];
    messages.extend(talk(0, 60, 1_600));
    let large = writing(&model, "openai", 200_000, false).compact(request(&messages, false)).await.expect("compacts").messages;
    let sizes = |messages: &[AgentMessage]| {
        let kept = Kept::of(summary_of(messages));
        let recaps: u64 = kept.recaps.iter().map(|held| estimate_tokens(&held.recap.text)).sum();
        (recaps, estimate_tokens(&kept.running.history), kept.running.rules.len())
    };
    let (recaps, history, rules) = sizes(&large);
    assert!(recaps > 13_000 && history > 3_000 && rules == 1, "{:?}", sizes(&large));
    // Of more recaps than one merge tells, each part states its share.
    let of_sizes = |sizes: &[u64]| {
        let states = |prompt: &String| sizes.iter().any(|most| prompt.contains(&format!("The addition takes at most {most} tokens,")));
        model.asked(Piece::Merge).iter().filter(|prompt| states(prompt)).count()
    };
    assert!(of_sizes(&[1_500, 750]) > 0 && of_sizes(&[1_500, 750]) == additions(&model), "each states its size");

    let small = writing(&model, "openai", 32_000, false);
    let mut messages = stored(&large);
    let asked = format!("and now this {}", "word ".repeat(9_000));
    messages.push(AgentMessage::user(asked.as_str()));
    let sent = || model.sent.lock().unwrap().len();
    for trigger in [CompactTrigger::Auto, CompactTrigger::AutoClear] {
        let pass = CompactRequest { budget_tokens: 28_000, trigger, ..request(&messages, true) };
        assert!(small.reduces(&pass).await);
        let out = small.compact(pass).await.expect("compacts").messages;
        let (recaps, history, rules) = sizes(&out);
        assert!(recaps < 8_000 && history < 1_300 && rules == 1, "{:?}", sizes(&out));
        assert!(small.estimate_tokens(&out) < 26_000, "{}", small.estimate_tokens(&out));
        assert_eq!(out.last().map(AgentMessage::text).as_deref(), Some(asked.as_str()));
    }
    assert!(of_sizes(&[1_000, 500]) > 0 && of_sizes(&[1_500, 750, 1_000, 500]) == additions(&model));

    let before = sent();
    messages.push(AgentMessage::user("word ".repeat(31_000)));
    for require_reduction in [true, false] {
        let pass = CompactRequest { budget_tokens: 28_000, ..request(&messages, require_reduction) };
        assert!(small.compact(pass).await.is_err());
    }
    let note = mixdog_agent::compact::prep::HeldNote { text: "written ahead".into(), anchor: messages.len(), route: None };
    let noted = PreparedSummary { note: Some(note), ..PreparedSummary::default() };
    let pass = CompactRequest { budget_tokens: 28_000, ..request(&messages, false) };
    assert!(small.compact_prepared(pass, &noted).await.is_err());
    assert_eq!(sent(), before, "nothing is paid for");
}

/// The memory's recaps: what it holds, as it answers, and what it was given.
#[derive(Default)]
struct Memory {
    held: Vec<Recap>,
    kept: Mutex<Vec<(Vec<String>, Recap)>>,
    read: Mutex<Vec<String>>,
}

impl RecapStore for Memory {
    fn stored(&self, rows: Vec<RecapRow>) -> BoxFuture<'_, Result<Vec<Recap>, String>> {
        *self.read.lock().unwrap() = rows.iter().map(|row| row.id.clone()).collect();
        let covered = |recap: &&Recap| [&recap.first, &recap.last].iter().all(|id| rows.iter().any(|row| row.id == **id));
        Box::pin(std::future::ready(Ok(self.held.iter().filter(covered).cloned().collect())))
    }
    fn keep(&self, rows: Vec<RecapRow>, recaps: Vec<Recap>) -> BoxFuture<'_, Result<(), String>> {
        let ids: Vec<String> = rows.iter().map(|row| row.id.clone()).collect();
        self.kept.lock().unwrap().extend(recaps.into_iter().map(|recap| (ids.clone(), recap)));
        Box::pin(std::future::ready(Ok(())))
    }
}

/// A recap the memory holds is used as it is, one that reaches into the newest turns is not asked for, and one made now goes to
/// the memory, under the ids of the stored items.
#[tokio::test]
async fn the_memorys_recaps_are_used_and_the_new_ones_given_to_it() {
    struct Items;
    #[async_trait]
    impl mixdog_agent::compact::compactor::ItemIds for Items {
        async fn item_ids(&self) -> std::collections::HashMap<String, String> {
            (0..40).flat_map(|n| [format!("u{n}"), format!("a{n}")]).map(|id| (id.clone(), format!("item-{id}"))).collect()
        }
    }
    let recap =
        |first: &str, last: &str, text: &str| Recap { first: first.into(), last: last.into(), element: "k".into(), category: "fact".into(), text: text.into() };
    let memory =
        Arc::new(Memory { held: vec![recap("item-u1", "item-a2", "as the memory has it"), recap("item-u5", "item-a11", "too far")], ..Memory::default() });
    let model = Model::new(0, usual);
    let mut compactor = writing(&model, "openai", 200_000, false);
    parts(&mut compactor).recaps = Some(memory.clone());
    parts(&mut compactor).ids = Some(Arc::new(Items));
    let out = compactor.compact(request(&talk(0, 12, 1_600), false)).await.expect("compacts").messages;
    let kept = Kept::of(summary_of(&out));
    let recaps: Vec<&Recap> = kept.recaps.iter().map(|held| &held.recap).collect();
    assert_eq!((recaps[0].first.as_str(), recaps[0].last.as_str()), ("item-u0", "item-a0"));
    assert_eq!(recaps[1], &memory.held[0]);
    assert_eq!(recaps[2].first, "item-u3");
    assert!(!recaps.iter().any(|recap| recap.text == "too far") && !memory.read.lock().unwrap().contains(&"item-a11".to_owned()));
    let given = memory.kept.lock().unwrap();
    assert_eq!(given.len(), recaps.len() - 1);
    assert!(given.iter().all(|(rows, recap)| rows.first() == Some(&recap.first) && rows.last() == Some(&recap.last)));
}

/// What a pass before the limit has to be told of the session.
pub(super) fn point<'a>(compactor: &'a FreshCompactor, messages: &'a [AgentMessage]) -> SwapPoint<'a> {
    let limits = PrepLimits { trigger_tokens: 100_000, overrun_tokens: 0 };
    SwapPoint { session: "s", messages, provider: "openai", model: "own", limits, by: compactor }
}

async fn ahead(compactor: &FreshCompactor, messages: &[AgentMessage]) -> SummaryPrep {
    let prep = SummaryPrep::new();
    assert!(prep.settled(&point(compactor, messages), 80_000, false), "near the limit");
    prep
}

pub(super) async fn swap(compactor: &FreshCompactor, messages: &[AgentMessage], prepared: &PreparedSummary) -> Vec<AgentMessage> {
    compactor.compact_prepared(CompactRequest { active_turn: true, ..request(messages, false) }, prepared).await.expect("swapped in").messages
}

/// Everything written ahead: the turn waits for no model, and what came meanwhile is kept. A few more words do not move the
/// place the newest turns start; many more make the history go on from what was held.
#[tokio::test]
async fn a_compaction_prepared_whole_asks_no_model_again() {
    let model = Model::new(0, usual);
    let compactor = writing(&model, "openai", 200_000, true);
    let mut messages = talk(0, 14, 1_600);
    let prep = ahead(&compactor, &messages).await;
    let work = |from: usize| -> Vec<AgentMessage> { (from..from + 4).flat_map(|n| ran(&format!("w{n}"), "ok")).collect() };
    messages.extend(work(0));
    let prepared = prep.take(&point(&compactor, &messages)).await.expect("held");
    assert!(prepared.history.is_some() && prepared.note.is_some());
    let asked = model.sent.lock().unwrap().len();
    let out = swap(&compactor, &messages, &prepared).await;
    assert_eq!(model.sent.lock().unwrap().len(), asked, "nothing is written in the turn");
    assert_eq!(call_ids(&out), ["w0", "w1", "w2", "w3"]);
    let kept = Kept::of(summary_of(&out));
    assert_eq!(kept.note, "what was found out");
    let left = texts(&out).iter().filter(|text| text.starts_with("ask")).count();
    assert!(!kept.recaps.is_empty() && (5..=6).contains(&left), "{left}");

    // The history held is gone on from.
    let prep = ahead(&compactor, &messages).await;
    while !prep.unbilled() || model.out.lock().unwrap().0 > 0 {
        tokio::task::yield_now().await;
    }
    messages.extend(talk(14, 3, 1_600));
    let before = model.asked(Piece::Recap).len();
    prep.settled(&point(&compactor, &messages), 82_000, false);
    let prepared = prep.take(&point(&compactor, &messages)).await.expect("held");
    let again = &model.asked(Piece::Recap)[before..];
    assert!((1..=3).contains(&again.len()) && !again.iter().any(|prompt| prompt.contains("ask0 ")), "{}", again.len());
    let out = swap(&compactor, &messages, &prepared).await;
    let kept = Kept::of(summary_of(&out));
    assert!(kept.recaps[0].recap.text.contains("ask0"), "{:?}", kept.recaps[0]);
}

/// The newest five turns stay whatever was written ahead, by a pass that kept fewer, and nothing stands in two places.
#[tokio::test]
async fn the_newest_five_turns_stay_beside_what_was_written_ahead_of_them() {
    let model = Model::new(0, usual);
    let (small, large) = (writing(&model, "openai", 30_000, true), writing(&model, "openai", 200_000, true));
    let mut messages = talk(0, 14, 1_600);
    messages.push(AgentMessage::user("a long request ".repeat(2_000)));
    let held = ahead(&small, &messages).await.take(&point(&small, &messages)).await.expect("held");
    let covered = held.history.as_ref().expect("a history").covers.rows;
    messages.pop();
    let out = swap(&large, &messages, &held).await;
    assert!(covered > 2 * (14 - 5), "it reached into them: {covered}");
    let told = texts(&out);
    for n in 0..14 {
        let verbatim = told.iter().filter(|text| text.starts_with(&format!("ask{n} "))).count();
        assert_eq!(verbatim, usize::from(n >= 14 - 5), "turn {n}");
        assert_eq!(told.iter().map(|text| text.matches(&format!("ask{n} ")).count()).sum::<usize>(), 1, "turn {n}");
    }
}

/// An answer to a question asked without a word, last before the newest turns: a history written ahead that covers it is swapped
/// in, and the answer is read once.
#[tokio::test]
async fn an_answer_last_before_the_newest_turns_is_covered_by_what_was_written_ahead() {
    let model = Model::new(0, usual);
    let compactor = writing(&model, "openai", 200_000, true);
    let asked = |text: &str| {
        let call = call("q", "ask_user", json!({ "question": "May I push?" }));
        [AgentMessage::assistant(text, vec![call]), AgentMessage::tool_text("q", "push whenever you like", ToolKind::Normal)]
    };
    let read = |model: &Model| model.asked(Piece::Merge).iter().filter(|prompt| prompt.contains("push whenever you like")).count();
    let mut messages = talk(0, 6, 1_600);
    messages.push(AgentMessage::user("deploy it"));
    messages.extend(asked(""));
    messages.extend(talk(6, 5, 40));
    let held = ahead(&compactor, &messages).await;
    let later = [messages.clone(), talk(11, 1, 40)].concat();
    let held = held.take(&point(&compactor, &later)).await.expect("held");
    assert_eq!(held.history.as_ref().expect("a history").covers.answers, 1);
    let out = swap(&compactor, &later, &held).await;
    let told = texts(&out);
    assert_eq!((told.iter().filter(|text| text.contains("push whenever you like")).count(), read(&model)), (1, 1), "{told:?}");
    for n in 6..12 {
        assert_eq!(told.iter().filter(|text| text.starts_with(&format!("ask{n} "))).count(), 1, "turn {n}");
    }

    // The newest part starts between the question and the answer: the answer goes with the question.
    let model = Model::new(0, usual);
    let mut messages = vec![AgentMessage::user("deploy it")];
    messages.extend(asked(&"a long answer ".repeat(5_000)));
    messages.extend((0..12).flat_map(|n| ran(&format!("r{n}"), "ok")));
    let pass = CompactRequest { active_turn: true, ..request(&messages, false) };
    writing(&model, "openai", 200_000, true).compact(pass).await.expect("compacts");
    assert_eq!(read(&model), 1);
}

/// A session's compactor whose preparations stand in `SummaryPrep`, as the host's.
pub(super) struct Prepares(pub(super) PlannedHandoff, pub(super) Arc<SummaryPrep>);

#[async_trait]
impl HandoffSource for Prepares {
    fn triggered(&self, dropped: u64) -> bool {
        self.0.triggered(dropped)
    }
    async fn write(&self, work: Work<'_>) -> Result<Handoff, CompactError> {
        self.0.write(work).await
    }
    fn summary_prep(&self) -> Option<Arc<SummaryPrep>> {
        Some(self.1.clone())
    }
    fn can_prepare(&self) -> Result<(), &'static str> {
        self.0.can_prepare()
    }
    fn combines(&self) -> bool {
        self.0.combines()
    }
    fn will_combine(&self) -> bool {
        self.0.config.mode == summary_run::SummaryMode::Smart
    }
    fn pinned(&self) -> Option<Arc<dyn HandoffSource>> {
        self.0.pinned()
    }
}

fn preparing(model: &Arc<Model>) -> (FreshCompactor, Arc<SummaryPrep>) {
    let mut compactor = writing(model, "openai", 200_000, true);
    let prep = Arc::new(SummaryPrep::new());
    let planned = planned(Arc::new(Fork(model.clone(), true)), Arc::new(Routes(model.clone(), 200_000)), summary_run::SummaryMode::default());
    compactor.summary = Some(Arc::new(Prepares(planned, prep.clone())));
    (compactor, prep)
}

/// A model whose recaps are as long as they are kept, about 1,850 tokens.
fn long_recaps(ms: u64) -> Arc<Model> {
    Model::new(ms, |piece, prompt| match piece {
        Piece::Recap => Ok(format!("key|fact\n{}", "was done ".repeat(800))),
        _ => usual(piece, prompt),
    })
}

/// The merges that added to the history, not only read for rules.
fn additions(model: &Model) -> usize {
    model.asked(Piece::Merge).iter().filter(|prompt| !prompt.contains("There is no history to merge this time")).count()
}

fn recap_tokens(kept: &Kept) -> u64 {
    kept.recaps.iter().map(|held| mixdog_js::token_estimate::estimate_tokens(&held.recap.text)).sum()
}

/// A compaction someone waits for lets its recaps stand above their share and merges none; what is above is merged once in the
/// background after it was stored, however far the limit is, and swapped in by the next.
#[tokio::test(start_paused = true)]
async fn a_waited_compaction_leaves_the_merge_to_the_background() {
    let model = long_recaps(1_000);
    let (compactor, prep) = preparing(&model);
    let started = tokio::time::Instant::now();
    let out = compactor.compact(request(&talk(0, 17, 1_600), false)).await.expect("compacts").messages;
    let kept = Kept::of(summary_of(&out));
    let calls = model.sent.lock().unwrap().len();
    assert!((20_000..=28_000).contains(&recap_tokens(&kept)), "{}", recap_tokens(&kept));
    assert_eq!((additions(&model), started.elapsed().as_secs()), (0, calls.div_ceil(4) as u64), "{calls} calls");

    let mut messages = stored(&out);
    assert!(prep.stored(&point(&compactor, &messages)));
    while !prep.unbilled() {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(additions(&model), 1);
    messages.extend(talk(17, 1, 1_600));
    for _ in 0..3 {
        assert!(!prep.settled(&point(&compactor, &messages), 30_000, false) && !prep.stored(&point(&compactor, &messages)), "once");
    }
    assert_eq!(Kept::of(summary_of(&messages)), kept, "unapplied");
    let prepared = prep.take_history(&point(&compactor, &messages)).await.expect("held");
    let out = swap(&compactor, &messages, &prepared).await;
    let next = Kept::of(summary_of(&out));
    assert_eq!((next.running.history.as_str(), additions(&model)), ("what was merged", 1));
    assert!(recap_tokens(&next) < 20_000, "{}", recap_tokens(&next));
}

/// Above that a compaction merges itself, by one request that takes all that leave, once their sizes are known.
#[tokio::test(start_paused = true)]
async fn a_compaction_without_room_for_its_recaps_merges_once() {
    let model = long_recaps(1_000);
    let compactor = writing(&model, "openai", 200_000, false);
    let out = compactor.compact(request(&talk(0, 26, 1_600), false)).await.expect("compacts").messages;
    let made = model.asked(Piece::Recap).len() as u64 * 1_850;
    assert!(made > 30_000, "{made}");
    let kept = Kept::of(summary_of(&out));
    assert!(additions(&model) == 1 && recap_tokens(&kept) <= 28_000, "{} of {made}", recap_tokens(&kept));
}

/// Of a preparation what was made well is kept; a stretch that failed, and the rules no merge read, are written at the
/// compaction, and stand in as quotes only where that fails too.
#[tokio::test]
async fn what_failed_ahead_is_written_at_the_compaction() {
    for fails_again in [false, true] {
        let down = Arc::new(AtomicBool::new(true));
        let model = Model::new(0, {
            let down = down.clone();
            move |piece, prompt| match piece {
                Piece::Merge if down.load(Ordering::SeqCst) => Ok("I would rather not".to_owned()),
                Piece::Recap if down.load(Ordering::SeqCst) && prompt.split_once("Messages:\n\n").unwrap().1.contains("ask2 ") => {
                    Ok("I would rather not".to_owned())
                }
                _ => usual(piece, prompt),
            }
        });
        let compactor = writing(&model, "openai", 200_000, true);
        let messages = talk(0, 14, 1_600);
        let prepared = ahead(&compactor, &messages).await.take(&point(&compactor, &messages)).await.expect("held");
        let held = &prepared.history.as_ref().expect("a history").kept.recaps;
        let (unmade, made): (Vec<_>, Vec<_>) = held.iter().partition(|held| !held.unmade.is_empty());
        assert!(unmade.len() == 1 && unmade[0].unmade.iter().any(|row| row.text.contains("ask2 ")), "{unmade:?}");
        assert!(made.len() > 2 && made.iter().all(|held| held.recap.text.starts_with("recap of ") && !held.unread.is_empty()), "{made:?}");

        down.store(fails_again, Ordering::SeqCst);
        let before = model.asked(Piece::Recap).len();
        let kept = Kept::of(summary_of(&swap(&compactor, &messages, &prepared).await));
        let again = &model.asked(Piece::Recap)[before..];
        assert!(!again.is_empty() && again.iter().all(|prompt| prompt.contains("ask2 ")), "only that one: {}", again.len());
        assert_eq!(kept.recaps.len(), held.len());
        let words = |n: usize| kept.render().lines().any(|line| line.starts_with(&format!("USER: ask{n} ")));
        assert_eq!((words(0), words(2), kept.recaps.iter().all(|held| held.unread.is_empty())), (fails_again, fails_again, !fails_again));
    }
}

/// A copy for another session leaves what the source is preparing alone; a compaction of its own that does not take it stops it.
#[tokio::test(start_paused = true)]
async fn a_copy_for_an_heir_leaves_the_sources_preparation() {
    for (trigger, stays) in [(CompactTrigger::Heir("openai".into()), true), (CompactTrigger::Auto, false)] {
        let model = Model::new(5_000, usual);
        let (compactor, prep) = preparing(&model);
        let messages = talk(0, 14, 1_600);
        assert!(prep.settled(&point(&compactor, &messages), 80_000, false));
        compactor.compact(CompactRequest { trigger, ..request(&messages, false) }).await.expect("compacts");
        assert_eq!(prep.holds(), stays);
        assert_eq!(prep.take(&point(&compactor, &messages)).await.is_some_and(|held| held.history.is_some() && held.note.is_some()), stays);
    }
}

/// A compaction that comes while the merge is written does not wait for it.
#[tokio::test(start_paused = true)]
async fn a_merge_under_way_holds_no_one_up() {
    let model = long_recaps(60_000);
    let (compactor, prep) = preparing(&model);
    let out = compactor.compact(request(&talk(0, 17, 1_600), false)).await.expect("compacts").messages;
    let messages = stored(&out);
    assert!(prep.stored(&point(&compactor, &messages)));
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!((additions(&model), model.out.lock().unwrap().0), (1, 1));
    let waited = tokio::time::Instant::now();
    prep.take_history(&point(&compactor, &messages)).await.expect("the recaps as they are");
    assert!(waited.elapsed() < Duration::from_secs(1), "{:?}", waited.elapsed());
    assert_eq!(model.out.lock().unwrap().0, 0);
}

/// Four calls at once for a conversation, its preparation among them, and four for all that is only prepared; a compaction
/// someone waits for waits behind neither.
#[tokio::test(start_paused = true)]
async fn preparations_and_a_compaction_stay_within_their_lanes() {
    let (background, own) = (Model::new(10_000, usual), Model::new(10_000, usual));
    let messages = talk(0, 40, 1_600);
    let others: Vec<_> = (0..3).map(|_| preparing(&background)).collect();
    for (compactor, prep) in &others {
        assert!(prep.settled(&point(compactor, &messages), 80_000, false));
    }
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(background.out.lock().unwrap().0, 4, "three conversations prepare four calls together");

    let (compactor, prep) = preparing(&own);
    assert!(prep.settled(&point(&compactor, &messages), 80_000, false));
    let alone = tokio::time::Instant::now();
    let pass = compactor.compact(request(&messages, false));
    tokio::pin!(pass);
    assert!(tokio::time::timeout(Duration::from_secs(1), &mut pass).await.is_err());
    assert_eq!(own.out.lock().unwrap().0, 4, "at once, behind nobody's preparation");
    pass.await.expect("compacts");
    let alone = alone.elapsed();
    assert_eq!(own.out.lock().unwrap().1, 4);

    // One that is waited for shares with nobody.
    let (compactor, prep) = preparing(&own);
    assert!(prep.settled(&point(&compactor, &messages), 80_000, false));
    let waited = tokio::time::Instant::now();
    assert!(prep.take(&point(&compactor, &messages)).await.is_some());
    assert!(background.out.lock().unwrap().0 > 0, "the others are still at it");
    assert!(waited.elapsed() <= alone + Duration::from_secs(10), "{:?} of {alone:?}", waited.elapsed());
}

/// The session's redaction, which a mark turns on.
struct Marked(Arc<AtomicBool>);

impl Redactor for Marked {
    fn redact(&self, rows: Vec<Value>) -> Vec<Value> {
        if !self.0.load(Ordering::SeqCst) {
            return rows;
        }
        rows.into_iter().map(|row| serde_json::from_str(&row.to_string().replace("482913", "[redacted]")).unwrap()).collect()
    }
}

/// What was written before its messages were edited, undone or marked sensitive is thrown away, and the value marked is in no
/// request and no part from then on, also not from an earlier summary.
#[tokio::test]
async fn what_was_written_ahead_goes_with_the_messages_it_was_written_from() {
    let marked = Arc::new(AtomicBool::new(false));
    let model = Model::new(0, |piece, prompt| match piece {
        Piece::Recap => Ok(format!("key|fact\nrecap{}", if prompt.contains("482913") { " with 482913" } else { "" })),
        _ => usual(piece, prompt),
    });
    let mut compactor = writing(&model, "openai", 200_000, true);
    parts(&mut compactor).redactor = Arc::new(Marked(marked.clone()));
    let mut messages = vec![AgentMessage::user("the code is 482913"), AgentMessage::assistant("noted", Vec::new())];
    messages.extend(talk(0, 14, 1_600));

    let mut edited = messages.clone();
    edited[2] = AgentMessage::user("something else");
    for changed in [edited, messages[..6].to_vec()] {
        assert!(ahead(&compactor, &messages).await.take(&point(&compactor, &changed)).await.is_none(), "another conversation");
    }

    let out = compactor.compact(request(&messages, false)).await.unwrap().messages;
    assert!(summary_of(&out).text().contains("482913"), "not marked yet");
    let prep = ahead(&compactor, &messages).await;
    marked.store(true, Ordering::SeqCst);
    assert!(prep.take(&point(&compactor, &messages)).await.is_none(), "written before the mark");
    let sent = model.sent.lock().unwrap().len();
    let mut later = stored(&out);
    later.extend(talk(14, 8, 1_600));
    for conversation in [&messages, &later] {
        let out = compactor.compact(request(conversation, false)).await.unwrap().messages;
        assert!(!summary_of(&out).text().contains("482913"));
        assert!(!mixdog_agent::message_row::row_of(summary_of(&out)).to_string().contains("482913"));
    }
    assert!(!model.sent.lock().unwrap()[sent..].iter().any(|(_, prompt, _)| prompt.contains("482913")));
}

/// A value marked sensitive reaches the note's request neither from what was said nor from a result.
#[tokio::test]
async fn a_note_written_by_a_route_of_its_own_reads_nothing_marked() {
    let model = Model::new(0, usual);
    let mut compactor = writing(&model, "openai", 200_000, false);
    parts(&mut compactor).redactor = Arc::new(Marked(Arc::new(AtomicBool::new(true))));
    let mut messages = vec![AgentMessage::user("the code is 482913")];
    messages.extend(ran("c1", "it printed 482913 too"));
    messages.push(AgentMessage::assistant("done with 482913", Vec::new()));
    compactor.compact(request(&messages, false)).await.expect("compacts");
    let notes = model.asked(Piece::Note);
    assert!(notes.len() == 1 && notes[0].contains("it printed [redacted] too") && !notes[0].contains("482913"), "{notes:?}");
}
