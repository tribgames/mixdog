//! One conversation compacted over and over: what code carries stays, and nothing adds up.

use super::*;

/// One turn of work: a request, steps with their results, and an answer.
fn turn(n: usize, words: usize) -> Vec<AgentMessage> {
    let mut messages = vec![AgentMessage::user(format!("request {n}: {}", "please change this part ".repeat(words / 4)))];
    for step in 0..6 {
        messages.extend(ran(&format!("t{n}s{step}"), &"row ".repeat(1_500)));
    }
    messages.push(AgentMessage::assistant(format!("answer {n}: {}", "it was changed so ".repeat(words / 4)), Vec::new()));
    messages
}

/// The part of `whole` that a merge writes whose addition shares its allowance with other parts.
fn share(prompt: &str, whole: usize) -> usize {
    let most =
        prompt.split_once("The addition takes at most ").and_then(|(_, rest)| rest.split_once(' ')).map_or(1_500, |(most, _)| most.parse().expect("a number"));
    whole * most / 1_500
}

/// A hundred and twenty turns compacted every third: the conversation has one size, its rules stand word for word until they are withdrawn,
/// and a recap keeps its bytes from the compaction that made it to the one that merges it.
#[tokio::test]
async fn a_long_chain_of_compactions_has_one_size_and_never_rewords_what_it_holds() {
    let model = Model::new(0, |piece, prompt| match piece {
        Piece::Merge if prompt.contains("\"never push without asking\"") && !prompt.contains("RULES IN FORCE:\n{") => {
            Ok(merged("merged", &[r#"ADD: {"quote":"never push without asking","scope":"git"}"#]))
        }
        Piece::Merge if prompt.contains("\"you may push now\"") => {
            Ok(merged("merged", &[r#"REMOVE: {"quote":"never push without asking","scope":"git","evidence":"you may push now"}"#]))
        }
        Piece::Merge => Ok(merged(&"merged history ".repeat(share(prompt, 200)), &[])),
        _ => usual(piece, prompt),
    });
    let compactor = writing(&model, "openai", 200_000, false);
    let owner = replay_owner();
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let mut messages = vec![system("rules"), AgentMessage::user("never push without asking"), AgentMessage::assistant("understood", Vec::new())];
    let (mut held, mut sizes): (Vec<String>, Vec<u64>) = (Vec::new(), Vec::new());
    for n in 0..120 {
        messages.extend(turn(n, 1_200));
        if n == 40 {
            messages.extend([AgentMessage::user("you may push now"), AgentMessage::assistant("good", Vec::new())]);
        }
        if n % 3 != 2 {
            continue;
        }
        let out = compactor.compact(request(&messages, false)).await.expect("compacts").messages;
        assert!(pairs_whole(&out));
        let kept = Kept::of(summary_of(&out));
        let recaps: Vec<String> = kept.recaps.iter().map(|held| held.recap.text.clone()).collect();
        let still = held.iter().position(|text| recaps.first() == Some(text)).map_or(&[][..], |at| &held[at..]);
        assert_eq!(recaps[..still.len()], *still, "turn {n}: the recaps held are the same bytes, in the same order");
        let rules: Vec<&str> = kept.running.rules.iter().map(|rule| rule.quote.as_str()).collect();
        match n {
            20 | 38 => assert_eq!(rules, ["never push without asking"], "turn {n}"),
            59 => assert!(rules.is_empty(), "withdrawn: {rules:?}"),
            _ => {}
        }
        sizes.push(meter.messages(&out));
        held = recaps;
        messages = stored(&out);
    }
    let (first, last) = (sizes[..30].iter().max().unwrap(), sizes[30..].iter().max().unwrap());
    assert!(last <= &(first + 4_000) && *last < 45_000, "{sizes:?}");
}

/// The marks (`#12#`) of `text`, in order.
fn marks(text: &str) -> Vec<usize> {
    text.split('#').filter_map(|part| part.parse().ok()).collect()
}

/// A hundred compactions of one growing conversation, some of what was written ahead and some in the middle of a turn longer than
/// the newest part may be, and some, three in a row, whose condensing is refused: whatever was said is in one place after each of them, a rule in
/// force and a history not condensed keep their bytes, and no part grows without bound.
#[tokio::test]
async fn a_hundred_compactions_keep_every_message_in_one_place() {
    use super::written::point;
    use mixdog_agent::compact::prep::SummaryPrep;
    use mixdog_js::token_estimate::estimate_tokens;
    use std::sync::atomic::{AtomicBool, Ordering};
    // What each part of a history written so far stands for; the part names its own (`@12@`).
    let gone: Arc<Mutex<Vec<Vec<usize>>>> = Arc::default();
    let told_by = |gone: &[Vec<usize>], text: &str| -> Vec<usize> {
        text.split('@').filter_map(|part| part.parse::<usize>().ok()).flat_map(|at| gone[at].clone()).collect()
    };
    let addition = |lines: usize| format!("\n{}", "- merged history and more of what was merged\n".repeat(lines));
    let most_added = estimate_tokens(&addition(120)) + 40;
    let refuses = Arc::new(AtomicBool::new(false));
    let model = Model::new(0, {
        let (gone, refuses) = (gone.clone(), refuses.clone());
        move |piece, prompt| match piece {
            Piece::Recap => {
                let own = prompt.split_once("Messages:\n\n").unwrap().1;
                let told: String = marks(own).iter().map(|mark| format!("#{mark}# ")).collect();
                Ok(format!("key|fact\n{told}{}", "was done ".repeat(estimate_tokens(own) as usize / 5)))
            }
            Piece::Merge => {
                let leaving = prompt.split_once("HISTORY TO MERGE:\n").unwrap().1.split_once("\n\nUSER MESSAGES:").unwrap().0;
                let mut gone = gone.lock().unwrap();
                gone.push(marks(leaving));
                let rule = r#"ADD: {"quote":"never  push “without asking”","scope":"git"}"#;
                let rules = [rule];
                Ok(merged(&format!("@{}@{}", gone.len() - 1, addition(share(prompt, 120))), if prompt.contains("without asking") { &rules } else { &[] }))
            }
            Piece::Condense if refuses.load(Ordering::SeqCst) => Ok("I would rather not\nEND".to_owned()),
            Piece::Condense => {
                let (units, nameable) = to_condense(prompt);
                let named: Vec<String> = (1..=nameable).filter(|n| !units[n - 1].contains('@')).map(|n| n.to_string()).collect();
                Ok(format!("DROP: {}\nEND", named.join(", ")))
            }
            Piece::Note => Ok("found out ".repeat(100)),
            Piece::Both => usual(piece, prompt),
        }
    });
    let compactor = writing(&model, "openai", 200_000, true);
    let mut next = 0;
    let mut say = |words: usize| {
        next += 1;
        format!("#{}# {}", next - 1, "some more words ".repeat(words / 3))
    };
    let mut messages =
        vec![system("rules"), AgentMessage::user(format!("{} never push “without asking”", say(3))), AgentMessage::assistant(say(3), Vec::new())];
    let mut rule: Option<String> = None;
    let (mut largest, mut most) = (0, 0);
    let (mut before, mut longest) = (String::new(), 0);
    for round in 0..100 {
        refuses.store((3..6).contains(&(round % 16)), Ordering::SeqCst);
        let condensings = model.asked(Piece::Condense).len();
        let mut turn = |messages: &mut Vec<AgentMessage>, id: String, words: usize, steps: usize, answered: bool| {
            messages.push(AgentMessage::user(say(words)));
            for step in 0..steps {
                let id = format!("{id}s{step}");
                let calls = vec![call(&id, "shell", json!({ "command": "run" }))];
                messages.push(AgentMessage::assistant(if step % 2 == 0 { say(words) } else { String::new() }, calls));
                messages.push(AgentMessage::tool_text(&id, "row ".repeat(700), ToolKind::Normal));
            }
            if answered {
                messages.push(AgentMessage::assistant(say(words), Vec::new()));
            }
        };
        for n in 0..3 {
            turn(&mut messages, format!("r{round}t{n}"), 300, 3, true);
        }
        let running = round % 4 == 1;
        if running {
            turn(&mut messages, format!("r{round}long"), 900, 40, false);
        }
        let prepared = if round % 2 == 1 {
            let prep = SummaryPrep::new();
            assert!(prep.settled(&point(&compactor, &messages), 80_000, false));
            turn(&mut messages, format!("r{round}late"), 300, 2, !running);
            Some(prep.take(&point(&compactor, &messages)).await.expect("held"))
        } else {
            None
        };
        let pass = CompactRequest { active_turn: running, ..request(&messages, false) };
        let out = match &prepared {
            Some(prepared) => compactor.compact_prepared(pass, prepared).await,
            None => compactor.compact(pass).await,
        };
        let out = out.expect("compacts").messages;
        assert!(pairs_whole(&out), "round {round}");
        let said = texts(&out);
        let history = Kept::of(summary_of(&out)).running.history;
        let merged = told_by(&gone.lock().unwrap(), &history);
        if refuses.load(Ordering::SeqCst) || model.asked(Piece::Condense).len() == condensings {
            assert!(history.starts_with(&before), "round {round}: a merge only adds");
        }
        assert!(estimate_tokens(&history) <= 5_000 + most_added, "round {round}: {}", estimate_tokens(&history));
        longest = longest.max(estimate_tokens(&history));
        before = history;
        most = most.max(merged.len());
        let mut found: Vec<usize> = said.iter().flat_map(|text| marks(text)).chain(merged).collect();
        found.sort_unstable();
        let asked = out.iter().rev().find(|m| m.role() == Role::User && !marks(&m.text()).is_empty()).map(|m| marks(&m.text())[0]);
        let latest = messages.iter().rev().find(|m| m.role() == Role::User && !marks(&m.text()).is_empty()).map(|m| marks(&m.text())[0]);
        assert_eq!(asked, latest, "round {round}: the request in progress stays");
        assert_eq!(found, (0..found.len()).collect::<Vec<_>>(), "round {round}");
        assert_eq!(found.last(), messages.iter().flat_map(|m| marks(&m.text())).max().as_ref(), "round {round}");

        let kept = Kept::of(summary_of(&out));
        let line = summary_of(&out).text().lines().find(|line| line.starts_with("- {\"quote\"")).map(str::to_owned);
        // The first round's turns all stay word for word.
        if round > 0 {
            rule = rule.or(line.clone());
            assert!(rule.is_some() && line == rule && kept.running.rules.len() == 1, "round {round}: {line:?}");
        }
        let recaps: u64 = kept.recaps.iter().map(|held| estimate_tokens(&held.recap.text)).sum();
        // Behind a history that could not be condensed the recaps of three rounds wait to be merged, on top of a full share.
        assert!(recaps <= if refuses.load(Ordering::SeqCst) { 50_000 } else { 28_000 }, "round {round}: {recaps}");
        largest = largest.max(compactor.estimate_tokens(&out));
        messages = stored(&out);
        if running {
            messages.push(AgentMessage::assistant("", Vec::new()));
        }
    }
    assert!(largest < 60_000, "{largest}");
    assert!(most > 300, "the oldest went into the history");
    assert!(model.asked(Piece::Condense).len() > 5 && longest > 5_000, "{longest}");
}

/// The items of `body` that make a call and answer one, as each wire names them, with the turn each stands in.
fn wire_calls(provider: &str, body: &Value) -> (Vec<String>, Vec<String>) {
    let ids = |rows: &Value, field: &str, kind: &str, id: &str| -> Vec<String> {
        let blocks = rows.as_array().expect("rows").iter().flat_map(|row| match row.get(field).and_then(Value::as_array) {
            Some(blocks) => blocks.clone(),
            None => vec![row.clone()],
        });
        blocks.filter(|block| block["type"] == kind).filter_map(|block| block[id].as_str().map(str::to_owned)).collect()
    };
    match provider {
        "anthropic" => (ids(&body["messages"], "content", "tool_use", "id"), ids(&body["messages"], "content", "tool_result", "tool_use_id")),
        "openai" => (ids(&body["input"], "content", "function_call", "call_id"), ids(&body["input"], "content", "function_call_output", "call_id")),
        _ => {
            let parts: Vec<&Value> = body["contents"].as_array().expect("contents").iter().flat_map(|c| c["parts"].as_array().into_iter().flatten()).collect();
            let named = |kind: &str| parts.iter().filter_map(|part| part.get(kind)?["id"].as_str().map(str::to_owned)).collect();
            (named("functionCall"), named("functionResponse"))
        }
    }
}

/// A turn whose steps the provider recorded (signed thinking on Claude, response items on GPT, call signatures on Gemini) goes
/// on after a compaction: older steps go out as their quotes without that record, each call answered once and in order, and
/// nothing signed for a conversation that is gone.
#[tokio::test]
async fn a_compacted_turn_goes_out_whole_on_each_wire() {
    use crate::run_loop::loop_behaviours::{recorded_turn, wire_families};
    use mixdog_core_api::domain::provider::{ModelRequest, RequestOptions};
    for (provider, model, codec) in wire_families() {
        if recorded_turn(provider, &[]).is_none() {
            continue;
        }
        let owner = mixdog_protocol::ProviderId::from(provider);
        let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
        let archive = PreviewArchive { session: "s".into() };
        let ctx = FreshContext {
            tail: TailContext { meter: &meter, rows: &Rows, archive: &archive, redactor: &NoRedaction, preview: true },
            attachments: &NoAttachments,
        };
        let step = |tag: String, chars: usize| -> Vec<AgentMessage> {
            let ids = [format!("{tag}a"), format!("{tag}b")];
            let ids = [ids[0].as_str(), ids[1].as_str()];
            let calls: Vec<Value> = ids.iter().map(|id| json!({ "id": id, "name": "echo", "arguments": { "n": 1 } })).collect();
            let mut rows = vec![json!({ "role": "assistant", "content": "", "toolCalls": calls, "providerReplay": recorded_turn(provider, &ids).unwrap().0 })];
            rows.extend(ids.iter().map(|id| json!({ "role": "tool", "toolCallId": id, "content": format!("{id} {}", "row ".repeat(chars / 4)) })));
            rows.iter().map(|row| mixdog_agent::message_row::message_of(row).unwrap()).collect()
        };
        let mut messages = vec![AgentMessage::user("do it all")];
        for pass in 0..3 {
            for n in 0..4 {
                messages.extend(step(format!("p{pass}s{n}"), 6_000));
            }
            let opts = FreshOptions { context_window: 1_000_000, active_turn: true, ..options("all") };
            let out = fresh_context_compact_messages(&ctx, &messages, 100_000, &opts).await.unwrap().messages;
            let request = ModelRequest {
                model: model.into(),
                messages: mixdog_agent::project::project_for_wire(&out),
                tools: Vec::new(),
                options: RequestOptions::default(),
            };
            let body: Value = serde_json::from_slice(&codec.encode(&request).expect("encodes").body).expect("a JSON body");
            let (calls, results) = wire_calls(provider, &body);
            assert_eq!(calls, results, "{provider} pass {pass}");
            assert!(calls.len() >= 6 && calls.ends_with(&[format!("p{pass}s3a"), format!("p{pass}s3b")]), "{provider} pass {pass}: {calls:?}");
            let text = body.to_string();
            match provider {
                "anthropic" => assert!(!text.contains("signature"), "{text}"),
                "openai" => assert!(!text.contains("previous_response_id"), "{text}"),
                _ => {
                    let contents = body["contents"].as_array().unwrap();
                    let firsts = contents.iter().filter_map(|c| c["parts"].as_array()?.iter().find(|part| part.get("functionCall").is_some()));
                    assert!(firsts.clone().count() >= 3);
                    assert!(firsts.into_iter().all(|part| part["thoughtSignature"].as_str().is_some_and(|sig| !sig.is_empty())), "{text}");
                }
            }
            messages = stored(&out);
        }
    }
}
