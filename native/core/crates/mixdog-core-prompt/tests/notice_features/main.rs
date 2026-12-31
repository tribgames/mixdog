//! The prompt-settings notice: a conversation whose settings moved after its prompt was built is told
//! once, in a size-capped reminder carried by its next turn, and the prompt folds the change in later.

use mixdog_core_prompt::prompt::notice::{
    NOTICE_MAX_BYTES, OwnedSections, ShippedRule, acknowledge_change, acknowledge_pending, carry_reminders, keep_told, note_presented, retell_change,
    snapshot_pending, stage_prompt_settings_notice,
};
use mixdog_store::schema::record::Header;
use serde_json::{Value, json};

const OPEN: &str = "<system-reminder>\nSettings changed during this conversation; each section replaces the matching part of your system prompt.";
const CLOSE: &str = "</system-reminder>";

fn notice_of(body: &str) -> String {
    format!("{OPEN}\n\n{body}\n\n{CLOSE}")
}

fn base() -> OwnedSections {
    OwnedSections { skills: "- tidy: x".into(), ..OwnedSections::default() }
}

fn session_presenting(sections: &OwnedSections) -> Header {
    let mut session = Header::new();
    session.insert("id".into(), json!("sess_x"));
    session.insert("promptSettings".into(), sections.record());
    session
}

fn stage(session: &mut Header, sections: &OwnedSections) -> Vec<String> {
    stage_prompt_settings_notice(session, sections, 1)
}

#[test]
fn a_conversation_with_no_recorded_settings_adopts_the_current_ones_silently() {
    let mut session = Header::new();
    assert!(stage(&mut session, &base()).is_empty());
    assert_eq!(session["promptSettings"], base().record());
    assert!(snapshot_pending(&session).is_none());
}

#[test]
fn a_changed_skill_list_is_told_once_and_acknowledged_once() {
    let mut session = session_presenting(&base());
    let now = OwnedSections { skills: "- tidy: x\n- docx: y".into(), ..base() };

    assert_eq!(stage(&mut session, &now), ["skills"]);
    let (revision, content) = snapshot_pending(&session).expect("a notice is staged");
    assert_eq!(revision, 1);
    assert_eq!(content, notice_of("# Skills\nAdded: docx"));

    assert!(!acknowledge_pending(&mut session, revision + 1), "another revision acknowledges nothing");
    assert_eq!(snapshot_pending(&session).map(|(r, _)| r), Some(1), "a turn that failed leaves the notice pending");

    assert!(acknowledge_pending(&mut session, revision));
    assert!(snapshot_pending(&session).is_none());
    assert!(!acknowledge_pending(&mut session, revision), "acknowledged once");

    assert_eq!(stage(&mut session, &now), ["skills"], "the prompt still differs, but the model was told");
    assert!(snapshot_pending(&session).is_none());
}

#[test]
fn moving_a_setting_back_to_the_prompts_value_is_told_too() {
    let mut session = session_presenting(&base());
    let now = OwnedSections { skills: "- tidy: x\n- docx: y".into(), ..base() };
    stage(&mut session, &now);
    let (revision, _) = snapshot_pending(&session).unwrap();
    acknowledge_pending(&mut session, revision);

    assert!(stage(&mut session, &base()).is_empty(), "the prompt and the settings agree again");
    let (_, content) = snapshot_pending(&session).expect("the model still believes docx is there");
    assert_eq!(content, notice_of("# Skills\nRemoved: docx"));
}

#[test]
fn a_restaged_change_replaces_the_unsent_notice_under_a_new_revision() {
    let mut session = session_presenting(&base());
    stage(&mut session, &OwnedSections { skills: "- tidy: x\n- docx: y".into(), ..base() });
    stage(&mut session, &OwnedSections { skills: "- tidy: x\n- pdf: z".into(), ..base() });
    let (revision, content) = snapshot_pending(&session).unwrap();
    assert_eq!(revision, 2);
    assert_eq!(content, notice_of("# Skills\nAdded: pdf"));
}

#[test]
fn a_response_language_change_names_the_new_language_or_says_it_is_gone() {
    let was = OwnedSections { language: "Korean".into(), response_language: json!({ "id": "ko", "name": "Korean" }), ..base() };
    let mut session = session_presenting(&was);
    let now = OwnedSections { language: "French".into(), response_language: json!({ "id": "fr", "name": "French" }), ..base() };
    assert_eq!(stage(&mut session, &now), ["language"]);
    assert_eq!(snapshot_pending(&session).unwrap().1, notice_of("# Language\nRespond in French from now on."));

    let none = OwnedSections { response_language: Value::Null, ..base() };
    let mut session = session_presenting(&was);
    assert_eq!(stage(&mut session, &none), ["language"]);
    assert_eq!(
        snapshot_pending(&session).unwrap().1,
        notice_of("# Language\nNo response language is set any more: reply in the language of the conversation.")
    );
}

#[test]
fn workflow_core_memory_and_orchestration_changes_are_each_told_in_their_own_section() {
    let was = OwnedSections {
        workflow: "w1".into(),
        workflow_id: "pack".into(),
        workflow_name: Some("pack".into()),
        core_memory: "remember x".into(),
        orchestration: "plan first".into(),
        orchestration_mode: "focused".into(),
        ..base()
    };
    let told = |now: &OwnedSections| {
        let mut session = session_presenting(&was);
        let changed = stage(&mut session, now);
        (changed, snapshot_pending(&session).unwrap().1)
    };

    let (changed, content) = told(&OwnedSections { workflow: "w2".into(), ..was.clone() });
    assert_eq!(changed, ["workflow"]);
    assert_eq!(content, notice_of("# Workflow\nThe \"pack\" workflow pack changed. It now reads:\nw2"));

    let (changed, content) = told(&OwnedSections { core_memory: String::new(), ..was.clone() });
    assert_eq!(changed, ["coreMemory"]);
    assert_eq!(content, notice_of("# Core Memory\nCore memory is now empty; the entries given earlier no longer apply."));

    let (changed, content) = told(&OwnedSections { core_memory: "remember y".into(), ..was.clone() });
    assert_eq!(changed, ["coreMemory"]);
    assert!(content.contains("no longer applies:\nremember y") && !content.contains("remember x"), "a removed entry is not repeated: {content}");
    let (_, content) = told(&OwnedSections { core_memory: "remember x\nremember y".into(), ..was.clone() });
    assert!(content.contains("Core memory was updated:\n+ remember y"), "{content}");

    let (changed, content) = told(&OwnedSections { orchestration: "plan twice".into(), ..was.clone() });
    assert_eq!(changed, ["orchestration"]);
    assert!(content.contains("# Orchestration Mode\nThe Focused orchestration mode instructions were edited:\n"), "{content}");
}

/// An edited workflow pack too long for the notice, or for the room other changes leave in it, is told as a diff and by its
/// file; a record of 1.5.10, which has no text of it, by its file alone, and an unchanged pack there is not told.
#[test]
fn an_edited_workflow_pack_is_told_with_its_text_its_changes_or_its_file() {
    const FILE: &str = "/d/workflows/pack/WORKFLOW.md";
    let pack = |text: &str| OwnedSections {
        workflow: text.into(),
        workflow_id: "pack".into(),
        workflow_name: Some("Pack".into()),
        workflow_file: FILE.into(),
        ..base()
    };
    let long = (0..100).map(|n| format!("- Step number {n} of the long workflow pack.")).collect::<Vec<_>>().join("\n");
    let rewritten = long.replace("Step", "Stage");
    let old_header = |sections: &OwnedSections| {
        let mut session = session_presenting(sections);
        session["promptSettings"]["texts"].as_object_mut().unwrap().shift_remove("workflow");
        session
    };
    let edited = format!("{long}\n- One more step.");
    let told = |mut session: Header, now: &OwnedSections| {
        stage(&mut session, now);
        let content = accept(&mut session);
        assert!(content.len() <= NOTICE_MAX_BYTES && !content.contains("next prompt rebuild"), "{content}");
        stage(&mut session, now);
        assert!(snapshot_pending(&session).is_none(), "told once");
        content
    };

    let head = "# Workflow\nThe \"Pack\" workflow pack changed";
    let content = told(session_presenting(&pack(&long)), &pack(&edited));
    assert_eq!(content, notice_of(&format!("{head}:\n+ - One more step.\nRead {FILE} for the full file.")));
    let content = told(session_presenting(&pack(&long)), &pack(&rewritten));
    assert!(content.contains("more changed lines)") && content.contains(&format!("Read {FILE} for the full file.")), "{content}");
    let crowded = OwnedSections { meta: format!("# Output Style: long\n{}", "Answer briefly. ".repeat(180)), ..pack(&"Work. ".repeat(400)) };
    let content = told(session_presenting(&pack("w1")), &crowded);
    assert!(content.contains(head) && content.contains(&format!("Read {FILE} for the full file.")) && !content.contains("It now reads"), "{content}");

    assert_eq!(told(old_header(&pack(&long)), &pack(&edited)), notice_of(&format!("{head}. Read {FILE} for the full file.")));
    assert_eq!(told(old_header(&pack("w1")), &pack("w2")), notice_of(&format!("{head}. It now reads:\nw2")));
    let mut session = old_header(&pack(&long));
    assert!(stage(&mut session, &pack(&long)).is_empty() && snapshot_pending(&session).is_none(), "nothing changed");
}

#[test]
fn a_new_output_style_is_named_and_a_removed_one_is_withdrawn() {
    let styled = OwnedSections { meta: "# Output Style: terse\nShort answers only.".into(), ..base() };
    let mut session = session_presenting(&base());
    stage(&mut session, &styled);
    assert_eq!(snapshot_pending(&session).unwrap().1, notice_of("# Output Style\nThe output style is now \"terse\".\n\nShort answers only."));

    let mut session = session_presenting(&styled);
    stage(&mut session, &base());
    assert_eq!(snapshot_pending(&session).unwrap().1, notice_of("# Output Style\nNo output style applies any more."));
}

/// The shipped styles hold up to 1.7 KB with their shared part: the text of a switch goes with it, whatever else changed.
#[test]
fn a_style_of_the_shipped_size_is_told_with_its_text() {
    let mut session = session_presenting(&base());
    let body = "Answer briefly. ".repeat(110);
    let files = (0..30).map(|n| format!("## /d/f{n}.md\n\n{}", "New line.".repeat(20))).collect::<Vec<_>>().join("\n\n");
    let now = OwnedSections { meta: format!("# Output Style: Detailed\n\n{body}"), instruction_files: format!("# Instruction Files\n\n{files}"), ..base() };
    stage(&mut session, &now);
    let content = accept(&mut session);
    assert!(content.len() <= NOTICE_MAX_BYTES && content.contains(body.trim()) && !content.contains("next prompt rebuild"), "{content}");
}

#[test]
fn a_changed_instruction_file_is_diffed_line_by_line_and_a_dropped_one_is_withdrawn() {
    let files = |a: &str| format!("# Instruction Files\n\n## /w/a.md\n\n{a}\n\n## /w/b.md\n\nkeep");
    let was = OwnedSections { instruction_files: files("one\ntwo"), ..base() };
    let mut session = session_presenting(&was);
    let now = OwnedSections { instruction_files: "# Instruction Files\n\n## /w/a.md\n\none\nthree".into(), ..base() };
    assert_eq!(stage(&mut session, &now), ["instructionFiles"]);
    let content = snapshot_pending(&session).unwrap().1;
    assert!(content.contains("## /w/a.md\n- two\n+ three\nRead /w/a.md for the full file."), "{content}");
    assert!(content.contains("## /w/b.md\nNo longer applies."), "{content}");
}

#[test]
fn an_oversized_change_is_cut_to_the_budget_and_the_rest_follows_in_the_next_notice() {
    let listing = |count: usize| {
        let mut text = String::from("# Instruction Files");
        for index in 0..count {
            text.push_str(&format!("\n\n## /d/f{index:03}.md\n\nbody {index}"));
        }
        text
    };
    let mut session = session_presenting(&base());
    let now = OwnedSections { instruction_files: listing(150), ..base() };
    stage(&mut session, &now);
    let (revision, content) = snapshot_pending(&session).unwrap();
    assert!(content.len() <= NOTICE_MAX_BYTES, "{} bytes", content.len());
    assert!(content.contains("more changed files follow in the next notice"), "{content}");
    assert!(content.contains("/d/f000.md"));

    acknowledge_pending(&mut session, revision);
    assert_eq!(session.get("promptSettingsRecheck"), Some(&json!(true)), "what was left out is checked again");

    stage(&mut session, &now);
    let (_, next) = snapshot_pending(&session).expect("the rest is told by the next notice");
    assert!(next.len() <= NOTICE_MAX_BYTES);
    assert!(!next.contains("/d/f000.md"), "what was told is not told again");
}

/// Whatever the notice has no room for, each one tells something new until all is told: a new order is told on its own, one too
/// long for any notice as far as it fits.
#[test]
fn a_reorder_with_more_changes_than_a_notice_holds_is_told_to_its_end() {
    let path = |n: usize| format!("/{}/f{n:03}.md", "long-folder-name/".repeat(8).trim_end_matches('/'));
    let files = |ids: &mut dyn Iterator<Item = usize>, text: &str| ids.map(|n| format!("## {}\n\n{text} {n}", path(n))).collect::<Vec<_>>().join("\n\n");
    let shipped: Vec<ShippedRule> =
        (0..40).map(|n| ShippedRule { path: path(n), file: format!("/app{}", path(n)), text: Some(format!("was {n}")), shared: true }).collect();
    let order = (0..40).rev().map(|n| format!("f{n:03}")).collect::<Vec<_>>().join(", ");
    let rules = |text: String| OwnedSections { custom_rules: text, shipped_rules: shipped.clone(), ..base() };
    let listed = |text: String| OwnedSections { instruction_files: format!("# Instruction Files\n\n{text}"), ..base() };
    for (was, now) in [
        (rules(String::new()), rules(format!("# Custom Rules\n\nOrder: {order}\n\n{}", files(&mut (0..40), "now")))),
        (rules(format!("# Custom Rules\n\n{}", files(&mut (99..100), "own"))), rules(format!("# Custom Rules\n\n{}", files(&mut (40..100), "own")))),
        (listed(files(&mut (0..90), "was")), listed(files(&mut (0..90).rev(), "now"))),
        (listed(files(&mut (0..90), "was")), listed(files(&mut (0..90).rev(), "was"))),
    ] {
        let mut session = session_presenting(&was);
        let mut told = Vec::new();
        stage(&mut session, &now);
        while snapshot_pending(&session).is_some() {
            let content = accept(&mut session);
            assert!(content.len() <= NOTICE_MAX_BYTES && !told.contains(&content), "notice {}: {content}", told.len());
            told.push(content);
            stage(&mut session, &now);
        }
        let all = told.concat();
        let edited = now.custom_rules.contains("now") || now.instruction_files.contains("now");
        let added = now.custom_rules.contains("own");
        assert_eq!(all.contains("order"), !added, "an added file is no new order: {all}");
        assert!((!edited || all.contains("f000.md") && all.contains("f039.md")) && (!added || all.contains("f098.md")), "{} notices", told.len());
        assert!(all.matches("order changed:").count() + all.matches("in this order:").count() <= 2, "the order is not told in each: {all}");
    }
}

/// What 1.5.10 recorded: a prompt's settings without the sections it did not know.
fn recorded_before(sections: &OwnedSections) -> Value {
    let mut record = sections.record();
    for key in ["projectInstructions", "customRules", "agentProfile"] {
        record["hashes"].as_object_mut().unwrap().shift_remove(key);
        record["texts"].as_object_mut().unwrap().shift_remove(key);
    }
    record
}

#[test]
fn a_header_of_an_older_build_is_told_of_the_edits_made_from_now_on() {
    let project = |text: &str| format!("# Project Instructions\n\n## /d/projects/common.md\n\n{text}");
    let docx = OwnedSections { skills: "- tidy: x\n- docx: y".into(), project_instructions: project("one"), ..base() };
    let mut session = Header::new();
    session.insert("promptSettings".into(), recorded_before(&base()));
    session.insert("promptSettingsTold".into(), recorded_before(&docx));
    stage(&mut session, &docx);
    assert!(snapshot_pending(&session).is_none(), "nothing is known to have changed");

    let edited = OwnedSections { project_instructions: project("two"), ..docx.clone() };
    stage(&mut session, &edited);
    let (_, content) = snapshot_pending(&session).expect("the edit is told");
    assert!(content.contains("# Project Instructions\n## /d/projects/common.md\n- one\n+ two\nRead /d/projects/common.md"), "{content}");
    stage(&mut session, &OwnedSections { project_instructions: String::new(), ..docx });
    let (_, content) = snapshot_pending(&session).expect("the deletion is told");
    assert!(content.contains("## /d/projects/common.md\nNo longer applies: \"one\" in your system prompt."), "{content}");
}

fn accept(session: &mut Header) -> String {
    let (revision, content) = snapshot_pending(session).expect("a notice is staged");
    assert!(acknowledge_pending(session, revision));
    content
}

/// A cut may leave any earlier notice standing: the next one says where each section it told of stands against the prompt.
#[test]
fn after_a_cut_the_next_notice_retracts_whatever_an_earlier_one_told() {
    const CLAUSE: &str = "This replaces every earlier notice about this section; what it does not list stands as in your system prompt.";
    let file = |text: &str| format!("# Custom Rules\n\n## /d/rules/shared/user-a.md\n\n{text}\n\n## /d/rules/shared/user-b.md\n\nkeep");
    let custom = |text: &str| OwnedSections { custom_rules: file(text), ..base() };
    let style =
        |name: &str, profile: &str| OwnedSections { meta: format!("# Output Style: {name}\nBody of {name}.\n\n# Profile Preferences\n- {profile}"), ..base() };
    let skills = |text: &str| OwnedSections { skills: text.into(), ..base() };
    let memory = |text: &str| OwnedSections { core_memory: text.into(), ..base() };
    let mode = |text: &str| OwnedSections { orchestration: text.into(), orchestration_mode: "focused".into(), ..base() };
    // (the prompt's, told by the turn that stays, told by the turn that is cut and in force, what the model must read)
    let cases = [
        (custom("one"), custom("two"), custom("three"), vec![format!("# Custom Rules\n{CLAUSE}\n## /d/rules/shared/user-a.md\n- one\n+ three")]),
        (custom("one"), custom("two"), base(), vec![format!("# Custom Rules\n{CLAUSE}\n"), "No longer applies: \"one\" in your system prompt.".to_owned()]),
        (
            style("terse", "old"),
            style("long", "old"),
            style("terse", "new"),
            vec!["# Output Style\nWhat your system prompt states applies".to_owned(), format!("# Profile\n{CLAUSE}\n- - old\n+ - new")],
        ),
        (skills("- tidy: x"), skills("- tidy: x\n- docx: y"), skills("- tidy: z"), vec!["# Skills\nWhat your system prompt states applies".to_owned()]),
        (memory("x"), memory("x\ny"), memory("x\nz"), vec![format!("# Core Memory\n{CLAUSE}\n"), "+ z".to_owned()]),
        (mode("plan"), mode("plan\nask"), mode("plan\ntest"), vec![format!("# Orchestration Mode\n{CLAUSE}\n"), "+ test".to_owned()]),
    ];
    for (prompt, kept, cut, wanted) in cases {
        let mut session = session_presenting(&prompt);
        stage(&mut session, &kept);
        accept(&mut session);
        stage(&mut session, &cut);
        if snapshot_pending(&session).is_some() {
            accept(&mut session);
        }
        session.extend(retell_change(&session).expect("told of").set);
        stage(&mut session, &cut);
        let content = accept(&mut session);
        for part in wanted {
            assert!(content.contains(&part), "{part:?} is missing of {content}");
        }
        stage(&mut session, &cut);
        assert!(snapshot_pending(&session).is_none(), "told once");
    }
}

/// The prompt holds project instructions, custom rules and a profile without their paths: a withdrawal quotes the text it
/// means, in every form a notice takes.
#[test]
fn a_withdrawn_file_is_named_by_the_text_the_prompt_holds() {
    let long = (1..=200).map(|n| format!("- Long rule number {n}.")).collect::<Vec<_>>().join("\n");
    let was = OwnedSections {
        project_instructions: format!("# Project Instructions\n\n## /d/projects/common.md\n\n# Rules\nShort.\n\n## /d/projects/alpha.md\n\n# Rules\n{long}"),
        ..base()
    };
    let mut session = session_presenting(&was);
    let left = OwnedSections { project_instructions: format!("# Project Instructions\n\n## /d/projects/alpha.md\n\n# Rules\n{long}"), ..base() };
    stage(&mut session, &left);
    let content = accept(&mut session);
    assert!(content.contains("## /d/projects/common.md\nNo longer applies: \"# Rules / Short.\" in your system prompt."), "{content}");

    for compact in [false, true] {
        let mut session = session_presenting(&was);
        if compact {
            session.insert("promptSettingsRecheck".into(), json!("compact"));
        }
        stage(&mut session, &OwnedSections { project_instructions: was.project_instructions.replace(&long, "gone").replace("alpha", "beta"), ..base() });
        let content = accept(&mut session);
        let line = content.lines().find(|line| line.contains("- Long rule number 1.")).expect("the withdrawn text");
        assert!(line.contains("/ - Long rule number 200.\"") && line.contains("201 lines") && line.contains("in your system prompt"), "{line}");
        assert!(line.len() < 400, "{line}");
    }
}

/// A cut may leave a notice of a value the settings and the prompt no longer have: the prompt's is said to apply, until a
/// turn that says so is accepted.
#[test]
fn a_told_section_is_told_again_after_a_cut_though_the_prompt_agrees_with_it() {
    let mut session = session_presenting(&base());
    assert!(retell_change(&session).is_none(), "nothing was told");
    for now in [OwnedSections { skills: "- tidy: x\n- docx: y".into(), ..base() }, base()] {
        stage(&mut session, &now);
        let (revision, _) = snapshot_pending(&session).unwrap();
        acknowledge_pending(&mut session, revision);
    }
    stage(&mut session, &base());
    assert!(session.get("promptSettingsTold").is_none());

    session.extend(retell_change(&session).expect("skills were told").set);
    for _ in 0..2 {
        stage(&mut session, &base());
        let (_, content) = snapshot_pending(&session).expect("told until accepted");
        assert!(content.contains("# Skills\nWhat your system prompt states applies"), "{content}");
    }
    let (revision, _) = snapshot_pending(&session).unwrap();
    acknowledge_pending(&mut session, revision);
    stage(&mut session, &base());
    assert!(snapshot_pending(&session).is_none(), "told once");
}

#[test]
fn a_rebuilt_prompt_presents_the_settings_and_clears_the_notice() {
    let mut session = session_presenting(&base());
    stage(&mut session, &OwnedSections { skills: "- tidy: x\n- docx: y".into(), ..base() });
    assert!(snapshot_pending(&session).is_some());
    let rebuilt = OwnedSections { skills: "- tidy: x\n- docx: y".into(), ..base() };
    note_presented(&mut session, &rebuilt);
    assert!(snapshot_pending(&session).is_none());
    assert_eq!(session["promptSettings"], rebuilt.record());
    assert!(stage(&mut session, &rebuilt).is_empty());
}

#[test]
fn a_turn_carries_the_notice_after_its_text_and_an_accepted_turn_acknowledges_it() {
    let mut session = session_presenting(&base());
    stage(&mut session, &OwnedSections { skills: "- tidy: x\n- docx: y".into(), ..base() });
    let (revision, block) = snapshot_pending(&session).unwrap();

    let plain = json!({ "role": "user", "content": "hello" });
    let carried = carry_reminders(&plain, &block, None, Some(revision)).unwrap();
    assert_eq!(carried["content"], json!(format!("hello\n\n{block}")));
    assert_eq!(carried["meta"]["promptSettingsNoticeRevision"], json!(revision));
    assert_eq!(carried["meta"]["runtimeUserContext"], json!({ "prefix": "", "suffix": format!("\n\n{block}") }));

    let blocks = json!({ "role": "user", "content": [{ "type": "text", "text": "hi" }] });
    let carried = carry_reminders(&blocks, &block, None, None).unwrap();
    assert_eq!(carried["content"][1], json!({ "type": "text", "text": format!("\n\n{block}") }));

    assert_eq!(carry_reminders(&plain, "", None, None), Some(plain.clone()), "no reminder keeps the message");
    assert!(carry_reminders(&json!({ "content": 5 }), &block, None, None).is_none());

    let change = acknowledge_change(&session, revision).expect("the accepted turn acknowledges");
    assert!(change.unset.contains(&"promptSettingsNotice".to_owned()));
    assert!(change.set.contains_key("promptSettingsTold"));
    assert!(acknowledge_change(&session, revision + 1).is_none());
}

/// A prompt composed anew over a conversation that keeps its notices leaves what they told told: the settings are compared with
/// it, then with the prompt again. 1.5.10 recorded no list of what was told.
#[test]
fn what_was_told_outlives_a_rebuilt_prompt() {
    let skills = |more: &str| OwnedSections { skills: format!("- tidy: x{more}"), ..base() };
    let (a, b, c) = (skills(""), skills("\n- docx: y"), skills("\n- pdf: z"));
    let rebuilt = |session: &Header, now: &OwnedSections| {
        let mut next = session.clone();
        note_presented(&mut next, now);
        keep_told(session, &mut next);
        stage(&mut next, now);
        next
    };
    for (told, now, wanted) in [
        (vec![], &c, None),
        (vec![&b], &b, None),
        (vec![&b], &c, Some("# Skills\nAdded: pdf\nRemoved: docx")),
        (vec![&b, &a], &c, Some("# Skills\nAdded: pdf")),
    ] {
        for of_1_5_10 in [false, true] {
            let mut session = session_presenting(&a);
            for sections in &told {
                stage(&mut session, sections);
                accept(&mut session);
            }
            if of_1_5_10 && told.len() < 2 {
                session.shift_remove("promptSettingsToldKeys");
            }
            let mut session = rebuilt(&session, now);
            assert_eq!(snapshot_pending(&session).map(|(_, content)| content), wanted.map(notice_of), "{told:?}");
            if wanted.is_some() {
                accept(&mut session);
            }
            for _ in 0..2 {
                stage(&mut session, now);
                assert!(snapshot_pending(&session).is_none(), "told once");
                session = rebuilt(&session, now);
            }
            assert_eq!(retell_change(&session).is_some(), !told.is_empty(), "a cut past the rebuild has it told again");
        }
    }
}
