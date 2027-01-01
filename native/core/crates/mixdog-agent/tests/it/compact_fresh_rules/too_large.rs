//! What was written for a conversation never ends it by its own size, whatever the window, the messages and the model.

use super::*;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use super::written::{planned, talk};
use mixdog_agent::compact::kept::Held;
use mixdog_agent::compact::recap::{Recap, RecapRow};
use mixdog_agent::compact::running::{RuleEntry, RunningSummary};
use mixdog_js::token_estimate::estimate_tokens;

/// One turn of the recorded conversation that died: field notes of about 11,700 tokens with a decision among them, and a short
/// answer.
fn shared_notes(n: usize) -> [AgentMessage; 2] {
    let note = |at: usize| match at % 2 {
        0 => format!("{at}. 피킹 웨이브 테스트 {}개 중 일부가 간헐적으로 실패해서 표 주임이 재현 절차를 적어 두기로 했어.", 2 + (at * n) % 60),
        _ => format!("{at}. 현장에서는 반품 처리 버튼이 누르기 작다는 의견이 있었고, 국 팀장이 시안을 {}개 받아 보기로 했어.", 2 + (at + n) % 60),
    };
    let lines: Vec<String> = (1..=180).map(|at| if at == 60 { format!("결정 {n}: 서버 wms-{n} 에는 배포하지 마.") } else { note(at) }).collect();
    let said = format!("작업 {n} 공유야. 도구는 쓰지 말고, 읽고 나서 두 문장 이내로만 답해.\n\n{}", lines.join("\n"));
    [AgentMessage::user(said), AgentMessage::assistant(format!("작업 {n} 확인: wms-{n} 에는 배포하지 않습니다."), Vec::new())]
}

/// The model of the recording: it does as the newest message says where it is only to read for rules, and says that nothing is
/// new of a recap of what the history tells already.
fn recorded(piece: Piece, prompt: &str) -> Answer {
    let given = |from: &str, to: &str| prompt.split_once(from).unwrap().1.split_once(to).unwrap().0.trim().to_owned();
    Ok(match piece {
        Piece::Recap if prompt.contains("결정 ") => {
            let n = prompt.split_once("결정 ").unwrap().1.split_once(':').unwrap().0;
            format!("wms-{n}|rule\n사용자가 현장 메모를 공유했고 wms-{n} 배포를 금지했어. {}", "메모에는 시험 실패와 버튼 크기 의견이 있어. ".repeat(20))
        }
        Piece::Recap => "작업 확인|fact\n확인했어.".to_owned(),
        Piece::Merge if prompt.contains("There is no history to merge this time") => "확인".to_owned(),
        Piece::Merge => {
            let (history, merged_in) = (given("\n\nRUNNING HISTORY:\n", "\n\nHISTORY TO MERGE:"), given("\n\nHISTORY TO MERGE:\n", "\n\nUSER MESSAGES:"));
            let named: Vec<&str> = merged_in.split_whitespace().filter(|word| word.starts_with("wms-") && !history.contains(word)).collect();
            merged(&if named.is_empty() { "(none)".to_owned() } else { format!("배포 금지: {}", named.join(" ")) }, &[])
        }
        _ => return usual(piece, prompt),
    })
}

/// A pass to the size a window of `window` tokens states.
fn in_window(messages: &[AgentMessage], window: u64) -> CompactRequest<'_> {
    CompactRequest { budget_tokens: window * 15 / 100, ..request(messages, false) }
}

/// The same once the provider has refused the conversation as too long: what no model is reached for is left out.
fn overflowed(messages: &[AgentMessage], window: u64) -> CompactRequest<'_> {
    CompactRequest { trigger: CompactTrigger::Reactive, ..in_window(messages, window) }
}

/// Three turns and a compaction, five times over, in the recorded window.
#[tokio::test]
async fn the_recorded_conversation_goes_on() {
    let model = Model::new(0, recorded);
    let compactor = writing(&model, "openai", 90_000, false);
    let mut messages: Vec<AgentMessage> = Vec::new();
    let mut longest = 0;
    for cycle in 0..5 {
        messages.extend((1..=3).flat_map(|turn| shared_notes(cycle * 3 + turn)));
        messages.extend([AgentMessage::user("도구 쓰지 말고 \"확인\"이라고만 답해."), AgentMessage::assistant("확인", Vec::new())]);
        let out = compactor.compact(in_window(&messages, 90_000)).await.unwrap_or_else(|error| panic!("cycle {cycle}: {error:?}")).messages;
        let recaps = Kept::of(summary_of(&out)).recaps;
        longest = recaps.iter().map(|held| estimate_tokens(&held.recap.text)).max().unwrap_or(0).max(longest);
        messages = stored(&out);
    }
    assert!(longest < 4_000, "no recap is the message itself: {longest}");
    // Half of what starts the next one, where the recorded ones left 60,000 and more.
    assert!(compactor.estimate_tokens(&messages) < 45_000, "{}", compactor.estimate_tokens(&messages));
}

/// Where a model writes nothing that can be used, in every window and with five huge turns: each pass ends after a few requests,
/// and the request in progress, the rules in force and what the next compaction reads are all there.
#[tokio::test]
async fn no_window_is_too_small_for_what_a_failing_model_leaves() {
    for window in [32_000, 64_000, 128_000, 200_000, 400_000, 1_000_000] {
        let model = Model::new(0, |piece, prompt| match piece {
            Piece::Note => Ok("- a fact found out\n".repeat(3_000)),
            Piece::Condense => usual(piece, prompt),
            _ => Ok("I would rather not".to_owned()),
        });
        let compactor = writing(&model, "openai", window, false);
        let mut messages = held_word_for_word();
        for n in 0..5 {
            messages.extend([
                AgentMessage::user(format!("huge{n} {}", "a pasted line\n".repeat(window as usize / 16))),
                AgentMessage::assistant(format!("read{n}"), Vec::new()),
            ]);
        }
        messages.extend((0..10).flat_map(|n| ran(&format!("c{n}"), &"결과 ".repeat(1_500))));
        messages.push(AgentMessage::user("and now this"));
        let out = compactor.compact(in_window(&messages, window)).await.unwrap_or_else(|error| panic!("{window}: {error:?}")).messages;
        let (size, kept) = (compactor.estimate_tokens(&out), Kept::of(summary_of(&out)));
        assert!(size < window * 9 / 10 && (window < 128_000 || size < window / 2), "{size} of {window}");
        assert!(pairs_whole(&out) && out.last().map(AgentMessage::text).as_deref() == Some("and now this"));
        assert_eq!(kept.running.rules.iter().map(|rule| rule.quote.as_str()).collect::<Vec<_>>(), ["never push"]);
        let unread: String = kept.recaps.iter().flat_map(|held| held.unread.iter().map(|row| row.text.as_str())).collect();
        assert!((0..5).all(|n| unread.contains(&format!("huge{n} ")) || texts(&out).iter().any(|text| text.starts_with(&format!("huge{n} ")))));
        assert!(unread.contains("old message 0"), "{window}");
        assert!(model.asked(Piece::Merge).len() <= 12, "{window}: {}", model.asked(Piece::Merge).len());
        let asked = model.asked(Piece::Recap);
        let once: HashSet<&String> = asked.iter().collect();
        assert!(asked.len() <= once.len() * 4, "{window}: {} of {}", asked.len(), once.len());
    }
}

/// A conversation stored before recaps were bounded: five messages of 11,000 tokens stand in it word for word.
fn held_word_for_word() -> Vec<AgentMessage> {
    let held = |n: usize| {
        let text = format!("old message {n} {}", "was written down here\n".repeat(2_700));
        let row = RecapRow { id: format!("o{n}"), user: true, text: text.clone(), ts_ms: 0 };
        let recap = Recap { first: row.id.clone(), last: row.id.clone(), element: "old".into(), category: "fact".into(), text: format!("USER: {text}") };
        Held { recap, unread: vec![row], ..Held::default() }
    };
    let running = RunningSummary { rules: vec![rule("never push")], history: "- it began\n- task A is open".into() };
    going_on(Kept { running, recaps: (0..5).map(held).collect(), ..Kept::default() })
}

fn rule(quote: &str) -> RuleEntry {
    RuleEntry { quote: quote.into(), scope: "all".into(), source: None, once: false }
}

/// A conversation that begins with what an earlier compaction kept.
fn going_on(kept: Kept) -> Vec<AgentMessage> {
    let header = "A previous model worked on this task and produced the compacted handoff summary below.\nmessages=9 sha256=00 roles=user:9";
    stored(&[kept.message(header), mixdog_agent::compact::messages::context_ack_message()])
}

/// It goes on in a small window, and its words are read for rules once a model can.
#[tokio::test]
async fn a_conversation_that_held_whole_messages_is_brought_down() {
    let model = Model::new(0, |piece, prompt| match piece {
        Piece::Merge if prompt.contains("old message 3 ") => Ok(merged("m", &[r#"ADD: {"quote":"old message 3","scope":"s"}"#])),
        _ => usual(piece, prompt),
    });
    let compactor = writing(&model, "openai", 64_000, false);
    let mut messages = held_word_for_word();
    messages.extend([AgentMessage::user("go on"), AgentMessage::assistant("done", Vec::new()), AgentMessage::user("and now this")]);
    let out = compactor.compact(in_window(&messages, 64_000)).await.expect("compacts").messages;
    let kept = Kept::of(summary_of(&out));
    assert!(compactor.estimate_tokens(&out) < 30_000, "{}", compactor.estimate_tokens(&out));
    assert_eq!(kept.running.rules.iter().map(|rule| rule.quote.as_str()).collect::<Vec<_>>(), ["never push", "old message 3"]);
    assert!(kept.running.history.starts_with("- it began\n- task A is open"));
}

fn quotes(kept: &Kept) -> Vec<&str> {
    kept.running.rules.iter().map(|rule| rule.quote.as_str()).collect()
}

/// The user's words no merge has read.
fn unread(kept: &Kept) -> String {
    kept.recaps.iter().flat_map(|held| held.unread.iter().map(|row| row.text.as_str())).collect::<Vec<_>>().join("\n")
}

/// Adds the ban where a merge is given it.
fn with_ban(piece: Piece, prompt: &str) -> Answer {
    let given = piece == Piece::Merge && prompt.rsplit_once("USER MESSAGES:").unwrap().1.contains("never touch prod");
    if given { Ok(merged("m", &[r#"ADD: {"quote":"never touch prod","scope":"servers"}"#])) } else { usual(piece, prompt) }
}

/// Whatever a model makes of one piece, a pass goes on and so does the next: the rules stay, a ban is among them or still to be
/// read, and the earlier note stands where no new one was written.
#[tokio::test]
async fn no_piece_that_cannot_be_written_ends_a_conversation() {
    type Bad = fn() -> Answer;
    let bad: [(&str, Bad); 4] = [
        ("fails", || Err(SummaryFailure::Failed("no".into()))),
        ("is refused", || Err(SummaryFailure::NextRoute("quota".into()))),
        ("is empty", || Ok(String::new())),
        ("is cut off", || Ok("half<cut>".into())),
    ];
    for window in [32_000, 200_000] {
        for failing in [Piece::Recap, Piece::Merge, Piece::Condense, Piece::Note] {
            for (how, answer) in bad {
                let what = format!("{failing:?} {how} in {window}");
                let model = Model::new(0, move |piece, prompt| if piece == failing { answer() } else { with_ban(piece, prompt) });
                let compactor = writing(&model, "openai", window, false);
                let history = (0..900).map(|n| format!("- step {n} was done and it was checked")).collect::<Vec<_>>().join("\n");
                let running = RunningSummary { rules: vec![rule("never push")], history };
                let mut messages = going_on(Kept { running, note: "the earlier note".into(), ..Kept::default() });
                messages.extend([AgentMessage::user("never touch prod"), AgentMessage::assistant("I will not", Vec::new())]);
                for pass in 0..2 {
                    messages.extend(talk(pass * 8, 8, 1_600));
                    let out = compactor.compact(overflowed(&messages, window)).await.unwrap_or_else(|error| panic!("{what}: {error:?}")).messages;
                    let kept = Kept::of(summary_of(&out));
                    assert!(quotes(&kept).contains(&"never push"), "{what}");
                    assert!(quotes(&kept).contains(&"never touch prod") || unread(&kept).contains("never touch prod"), "{what}");
                    assert_eq!(kept.note, if failing == Piece::Note { "the earlier note" } else { "what was found out" }, "{what}");
                    messages = stored(&out);
                }
                assert!(!model.asked(failing).is_empty() && model.sent.lock().unwrap().len() < 120, "{what}");
            }
        }
    }
}

/// The newest step alone is more than a note may read in a window of 32,000 tokens.
#[tokio::test]
async fn a_note_no_route_has_room_for_is_left_out() {
    let model = Model::new(0, usual);
    let mut compactor = writing(&model, "openai", 32_000, false);
    let (fork, routes) = (Arc::new(ColdFork), Arc::new(Routes(model.clone(), 32_000)));
    compactor.summary = Some(Arc::new(planned(fork, routes, summary_run::SummaryMode::default())));
    let mut messages = talk(0, 2, 1_600);
    messages.extend(ran("big", &"결과 ".repeat(15_900)));
    let out = compactor.compact(CompactRequest { active_turn: true, ..in_window(&messages, 32_000) }).await.expect("compacts").messages;
    assert!(model.asked(Piece::Note).is_empty() && Kept::of(summary_of(&out)).note.is_empty());
}

/// Beside a short request in progress stand a prefix, rules, the message that began it, unanswered notices and the newest
/// turns, together more than the window: all but the prefix, the rules and the request give way, and no word of the user is gone.
#[tokio::test]
async fn what_stands_beside_a_short_request_never_ends_a_conversation() {
    let model = Model::new(0, |piece, prompt| match piece {
        Piece::Merge => Err(SummaryFailure::NextRoute("overloaded".into())),
        _ => usual(piece, prompt),
    });
    let compactor = writing(&model, "openai", 32_000, false);
    let rules: Vec<RuleEntry> = (0..120).map(|n| rule(&format!("never touch the server number {n} without asking me first"))).collect();
    let mut messages = vec![system(&"a rule of the session ".repeat(1_000))];
    messages.extend(going_on(Kept { running: RunningSummary { rules: rules.clone(), history: String::new() }, ..Kept::default() }));
    messages.extend(talk(0, 6, 1_600));
    let began = format!("it began {}and ended", "with a long request ".repeat(2_500));
    messages.push(AgentMessage::user(began.as_str()));
    messages.extend(ran("c1", "ok"));
    messages.push(AgentMessage::sourced(Source::Steering, "first steer"));
    for pass in 0..4 {
        messages.extend((0..3).map(|n| AgentMessage::sourced(Source::TaskNotification, format!("notice {pass}.{n} {}", "and its report ".repeat(1_500)))));
        let latest = format!("steer {pass}");
        messages.push(AgentMessage::sourced(Source::Steering, latest.as_str()));
        let out = compactor.compact(overflowed(&messages, 32_000)).await.unwrap_or_else(|error| panic!("{pass}: {error:?}")).messages;
        let kept = Kept::of(summary_of(&out));
        assert_eq!(kept.running.rules, rules);
        assert!(texts(&out).contains(&latest) && compactor.estimate_tokens(&out) < 32_000);
        let said = format!("{}\n{}", unread(&kept), texts(&out).join("\n"));
        assert!(said.contains(&began) && (0..6).all(|n| said.contains(&format!("ask{n} "))), "{pass}");
        messages = stored(&out);
    }
}

/// The request fits alone and not beside the rules: its attachment goes by reference then too.
#[tokio::test]
async fn the_attachments_of_the_request_give_way_to_the_rules() {
    let model = Model::new(0, usual);
    let mut compactor = writing(&model, "openai", 32_000, false);
    parts(&mut compactor).attachments = Arc::new(Stored { referencable: true });
    let rules = (0..300).map(|n| rule(&format!("never touch the server number {n} without asking me first"))).collect();
    let mut messages = going_on(Kept { running: RunningSummary { rules, history: String::new() }, ..Kept::default() });
    messages.extend([AgentMessage::assistant("done", Vec::new()), AgentMessage::user(format!("ATTACHMENT {}", "word ".repeat(22_000)))]);
    let out = compactor.compact(in_window(&messages, 32_000)).await.expect("compacts").messages;
    assert_eq!(out.last().map(AgentMessage::text).as_deref(), Some("[attachment by reference]"));
    assert_eq!(Kept::of(summary_of(&out)).running.rules.len(), 300);
}

/// The first route has nothing to add to the history and a rule to add, the next one no rule.
#[tokio::test]
async fn a_rule_beside_no_addition_is_kept() {
    let asked = AtomicUsize::new(0);
    let model = Model::new(0, move |piece, prompt| match piece {
        Piece::Merge if prompt.contains("never touch prod") && asked.fetch_add(1, Ordering::SeqCst) == 0 => {
            Ok(merged("(none)", &[r#"ADD: {"quote":"never touch prod","scope":"servers"}"#]))
        }
        _ => usual(piece, prompt),
    });
    let compactor = writing(&model, "openai", 32_000, false);
    let mut messages = vec![AgentMessage::user("never touch prod"), AgentMessage::assistant("I will not", Vec::new())];
    messages.extend(talk(0, 10, 1_600));
    let out = compactor.compact(in_window(&messages, 32_000)).await.expect("compacts").messages;
    assert!(model.asked(Piece::Merge)[0].contains("HISTORY:\n<the addition>"), "it was to add");
    let kept = Kept::of(summary_of(&out));
    assert_eq!(quotes(&kept), ["never touch prod"]);
    assert!(!kept.running.history.is_empty(), "what left is asked for again");
}

/// A route that lifts one of two rules of the same words, without an addition, and the next one that says it again.
#[tokio::test]
async fn a_rule_lifted_twice_takes_no_other_with_it() {
    let asked = AtomicUsize::new(0);
    let model = Model::new(0, move |piece, prompt| match piece {
        Piece::Merge if prompt.contains("stop committing") => {
            let addition = if asked.fetch_add(1, Ordering::SeqCst) == 0 { "(none)" } else { "m" };
            Ok(merged(addition, &[r#"REMOVE: {"quote":"yes","scope":"commit","evidence":"stop committing"}"#]))
        }
        _ => usual(piece, prompt),
    });
    let compactor = writing(&model, "openai", 32_000, false);
    let yes = |scope: &str| RuleEntry { scope: scope.to_owned(), ..rule("yes") };
    let mut messages = going_on(Kept { running: RunningSummary { rules: vec![yes("commit"), yes("delete")], history: String::new() }, ..Kept::default() });
    messages.extend([AgentMessage::assistant("done", Vec::new()), AgentMessage::user("stop committing"), AgentMessage::assistant("I will", Vec::new())]);
    messages.extend(talk(0, 10, 1_600));
    let out = compactor.compact(in_window(&messages, 32_000)).await.expect("compacts").messages;
    let scopes: Vec<_> = Kept::of(summary_of(&out)).running.rules.into_iter().map(|rule| rule.scope).collect();
    assert_eq!(scopes, ["delete"]);
}

/// An addition out of its form, or in no one's words, leaves the messages it is from to be read.
#[tokio::test]
async fn a_rule_that_cannot_be_read_is_asked_for_again() {
    for bad in [r#"- ADD: {"quote":"never touch prod","scope":"servers"}"#, r#"ADD: {"quote":"do not touch prod","scope":"servers"}"#] {
        let down = Arc::new(AtomicUsize::new(1));
        let model = Model::new(0, {
            let down = down.clone();
            move |piece, prompt| match piece {
                Piece::Merge if down.load(Ordering::SeqCst) == 1 => Ok(merged("m", &[bad])),
                _ => with_ban(piece, prompt),
            }
        });
        let compactor = writing(&model, "openai", 200_000, false);
        let mut messages = vec![AgentMessage::user("never touch prod"), AgentMessage::assistant("I will not", Vec::new())];
        messages.extend(talk(0, 8, 1_600));
        let first = compactor.compact(in_window(&messages, 200_000)).await.expect("compacts").messages;
        assert!(summary_of(&first).text().contains("never touch prod") && unread(&Kept::of(summary_of(&first))).contains("never touch prod"));
        down.store(0, Ordering::SeqCst);
        let mut messages = stored(&first);
        messages.extend(talk(8, 2, 1_600));
        let second = compactor.compact(in_window(&messages, 200_000)).await.expect("compacts").messages;
        assert_eq!(quotes(&Kept::of(summary_of(&second))), ["never touch prod"], "{bad}");
    }
}

/// Every step a route of another model than [`Routes`].
struct OtherRoutes(Arc<Model>);

#[async_trait]
impl summary_run::RouteResolver for OtherRoutes {
    async fn resolve(&self, step: summary_run::RouteStep) -> Result<Option<summary_run::SummaryRoute>, SummaryFailure> {
        let route = Routes(self.0.clone(), 200_000).resolve(step).await?;
        Ok(route.map(|route| summary_run::SummaryRoute { model: format!("new-{}", route.model), ..route }))
    }
}

/// Words every merge refuses are given up after four compactions, and stay; those after them are read in the first. Another model
/// reads them, and what was said after them once more after them.
#[tokio::test]
async fn words_no_merge_takes_hold_up_no_others_and_are_not_paid_for_without_end() {
    for answer in ["I would rather not", "", "RULES:<cut>"] {
        let now_other = Arc::new(AtomicBool::new(false));
        let other = now_other.clone();
        let model = Model::new(0, move |piece, prompt| match piece {
            Piece::Merge if prompt.contains("cursed") && !other.load(Ordering::SeqCst) => Ok(answer.to_owned()),
            _ => with_ban(piece, prompt),
        });
        let mut compactor = writing(&model, "openai", 200_000, false);
        let mut messages = vec![AgentMessage::user(format!("cursed {}", "words ".repeat(2_000))), AgentMessage::assistant("well", Vec::new())];
        messages.extend([AgentMessage::user(format!("never touch prod {}", "at all ".repeat(1_500))), AgentMessage::assistant("no", Vec::new())]);
        messages.extend(talk(0, 6, 1_600));
        let cursed = |model: &Model| model.asked(Piece::Merge).iter().filter(|prompt| prompt.contains("cursed")).count();
        let mut paid = Vec::new();
        for pass in 0..8 {
            let out = compactor.compact(in_window(&messages, 200_000)).await.expect("compacts").messages;
            let kept = Kept::of(summary_of(&out));
            assert_eq!(quotes(&kept), ["never touch prod"], "{pass}");
            assert!(unread(&kept).contains("cursed words"), "{pass}");
            paid.push(cursed(&model));
            messages = stored(&out);
            messages.extend(talk(6 + pass, 1, 1_600));
        }
        assert!(paid[7] <= 32 && paid[3] > paid[2] && paid[4..].iter().all(|asked| *asked == paid[3]), "{answer}: {paid:?}");

        now_other.store(true, Ordering::SeqCst);
        let routes = Arc::new(OtherRoutes(model.clone()));
        compactor.summary = Some(Arc::new(planned(Arc::new(ColdFork), routes, summary_run::SummaryMode::default())));
        let asked = model.asked(Piece::Merge).len();
        let kept = Kept::of(summary_of(&compactor.compact(in_window(&messages, 200_000)).await.expect("compacts").messages));
        let again = model.asked(Piece::Merge)[asked..].concat();
        assert!(again.contains("cursed") && again.contains("at all at all") && unread(&kept).is_empty(), "{answer}: {}", unread(&kept));
        assert_eq!(quotes(&kept), ["never touch prod"]);
    }
}

/// A permission given up and read again by another model does not stand where that one cannot read the words that ended it since.
#[tokio::test]
async fn a_permission_read_again_counts_only_with_the_words_after_it() {
    let now_other = Arc::new(AtomicBool::new(false));
    let model = Model::new(0, {
        let other = now_other.clone();
        move |piece, prompt| {
            let said = prompt.rsplit_once("USER MESSAGES:").map_or("", |(_, said)| said);
            match piece {
                Piece::Merge if said.contains(if other.load(Ordering::SeqCst) { "no more pushing" } else { "you may push" }) => {
                    Ok("I would rather not".to_owned())
                }
                Piece::Merge if said.contains("you may push") => Ok(merged("m", &[r#"ADD: {"quote":"you may push","scope":"git"}"#])),
                _ => usual(piece, prompt),
            }
        }
    });
    let mut compactor = writing(&model, "openai", 200_000, false);
    let mut messages = Vec::new();
    for said in ["you may push", "no more pushing"] {
        messages.extend([AgentMessage::user(format!("{said} {}", "as told ".repeat(1_500))), AgentMessage::assistant("well", Vec::new())]);
    }
    messages.extend(talk(0, 6, 1_600));
    for pass in 0..6 {
        if pass == 4 {
            now_other.store(true, Ordering::SeqCst);
            let routes = Arc::new(OtherRoutes(model.clone()));
            compactor.summary = Some(Arc::new(planned(Arc::new(ColdFork), routes, summary_run::SummaryMode::default())));
        }
        let asked = model.asked(Piece::Merge).len();
        let out = compactor.compact(in_window(&messages, 200_000)).await.expect("compacts").messages;
        let kept = Kept::of(summary_of(&out));
        assert!(quotes(&kept).is_empty() && unread(&kept).contains("you may push") && unread(&kept).contains("no more pushing"), "{pass}");
        assert!(pass < 4 || model.asked(Piece::Merge)[asked..].iter().any(|prompt| prompt.contains("you may push")), "{pass}: read again");
        messages = stored(&out);
        messages.extend(talk(6 + pass, 1, 1_600));
    }
}

/// Words no route has room for are refused by none: they are read however late one has.
#[tokio::test]
async fn words_no_route_has_room_for_are_not_given_up() {
    let full = Arc::new(AtomicBool::new(true));
    let model = Model::new(0, {
        let full = full.clone();
        move |piece, prompt| match piece {
            Piece::Merge if full.load(Ordering::SeqCst) => Err(SummaryFailure::Overflow("too long".into())),
            _ => with_ban(piece, prompt),
        }
    });
    let compactor = writing(&model, "openai", 200_000, false);
    let mut messages = vec![AgentMessage::user("never touch prod"), AgentMessage::assistant("no", Vec::new())];
    messages.extend(talk(0, 6, 1_600));
    for pass in 0..6 {
        full.store(pass < 5, Ordering::SeqCst);
        let out = compactor.compact(in_window(&messages, 200_000)).await.expect("compacts").messages;
        assert_eq!(quotes(&Kept::of(summary_of(&out))).len(), usize::from(pass == 5), "{pass}");
        messages = stored(&out);
        messages.extend(talk(6 + pass, 1, 1_600));
    }
}

/// A permission read only after the words that end it does not come back: those are read again after it.
#[tokio::test]
async fn words_read_late_bring_back_no_permission_ended_since() {
    let down = Arc::new(AtomicUsize::new(1));
    let model = Model::new(0, {
        let down = down.clone();
        move |piece, prompt| match piece {
            Piece::Merge if prompt.contains("you may push") && down.load(Ordering::SeqCst) == 1 => Ok("I would rather not".to_owned()),
            Piece::Merge => {
                let said = prompt.rsplit_once("USER MESSAGES:").unwrap().1;
                let mut changes = Vec::new();
                if said.contains("you may push") {
                    changes.push(r#"ADD: {"quote":"you may push","scope":"git"}"#);
                }
                if said.contains("no more pushing") {
                    changes.push(r#"REMOVE: {"quote":"you may push","scope":"git","evidence":"no more pushing"}"#);
                }
                Ok(merged("m", &changes))
            }
            _ => usual(piece, prompt),
        }
    });
    let compactor = writing(&model, "openai", 200_000, false);
    let mut messages = Vec::new();
    for said in ["you may push", "no more pushing"] {
        messages.extend([AgentMessage::user(format!("{said} {}", "as told ".repeat(1_500))), AgentMessage::assistant("well", Vec::new())]);
    }
    messages.extend(talk(0, 6, 1_600));
    for pass in 0..3 {
        let out = compactor.compact(in_window(&messages, 200_000)).await.expect("compacts").messages;
        let kept = Kept::of(summary_of(&out));
        assert!(quotes(&kept).is_empty(), "{pass}");
        assert_eq!(unread(&kept).is_empty(), pass > 0, "{pass}");
        down.store(0, Ordering::SeqCst);
        messages = stored(&out);
        messages.extend(talk(6 + pass, 1, 1_600));
    }
}

/// What the user said in the middle of a long message is shown while no merge could read it: older recaps go for it.
#[tokio::test]
async fn unread_words_are_shown_whole_where_older_recaps_can_make_the_room() {
    let model = Model::new(0, |piece, prompt| match piece {
        Piece::Merge => Err(SummaryFailure::NextRoute("overloaded".into())),
        _ => usual(piece, prompt),
    });
    for (window, passes) in [(64_000, 1), (200_000, 3)] {
        let compactor = writing(&model, "openai", window, false);
        let mut messages = talk(0, 20, 1_600);
        let pad = "a line of the log\n".repeat(500);
        messages.extend([AgentMessage::user(format!("{pad}no, never push again\n{pad}")), AgentMessage::assistant("well", Vec::new())]);
        messages.extend(talk(20, 6, 1_600));
        for pass in 0..passes {
            let out = compactor.compact(overflowed(&messages, window)).await.expect("compacts").messages;
            let gone = Kept::of(summary_of(&out)).recaps.iter().any(|held| held.recap.text.is_empty());
            assert_eq!(gone, window < 200_000, "{pass} in {window}: only where there is no room beside them");
            assert!(texts(&out).iter().any(|text| text.contains("no, never push again")), "{pass} in {window}");
            assert!(compactor.estimate_tokens(&out) < window * 6 / 10, "{pass} in {window}: {}", compactor.estimate_tokens(&out));
            messages = stored(&out);
            messages.extend(talk(26 + pass, 1, 1_600));
        }
    }
}
