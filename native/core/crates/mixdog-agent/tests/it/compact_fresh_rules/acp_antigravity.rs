//! Antigravity CLI (#599) fresh-replay byte fit.

use super::*;
use mixdog_ai::providers::antigravity_cli::PROVIDER_ID;
use mixdog_ai::providers::antigravity_cli::host::PROMPT_TEXT_LIMIT;

const NEON_WINDOW: u64 = 1_048_576;

/// The answer to a refused request in a turn, or a pass between turns.
fn pass_over(messages: &[AgentMessage], in_turn: bool) -> CompactRequest<'_> {
    CompactRequest {
        budget_tokens: 157_286,
        trigger: if in_turn { CompactTrigger::Reactive } else { CompactTrigger::Auto },
        reference_latest_attachments: in_turn,
        active_turn: in_turn,
        ..request(messages, false)
    }
}

#[tokio::test]
async fn acp_antigravity_fresh_compaction_fits_multibyte_replay_and_preserves_mandatory_content() {
    use mixdog_agent::compact::messages::context_ack_message;
    use mixdog_agent::compact::skills::{CurrentSkill, CurrentSkillResult, CurrentSkills};

    struct KoreanSkill(String);
    #[async_trait]
    impl CurrentSkills for KoreanSkill {
        async fn resolve(&self, name: &str, _: bool) -> Result<Option<CurrentSkill>, String> {
            Ok((name == "korean-ops").then(|| CurrentSkill {
                body: self.0.clone(),
                result: Some(CurrentSkillResult { summary: "Loaded skill: korean-ops".to_owned(), native: None }),
            }))
        }
    }

    let protected_policy = format!("<system-reminder>\nProtected policy: preserve verbatim.\n{}\n</system-reminder>", "보호규칙".repeat(1_000));
    let pending_notif = format!(
        "<task-notification>\n<task-id>job-599</task-id>\n<status>completed</status>\n<summary>배치 검증 완료</summary>\n<result>\n필수 알림 본문 {}\n</result>\n</task-notification>",
        "알림상세".repeat(1_000)
    );
    let latest_user = format!("최신 한국어 요청: 필수 본문을 보존하고 압축 후에도 150KB 이하로 맞춰 주세요.\n{}", "요청상세".repeat(1_800));
    let skill_body = format!("<skill>\n<name>korean-ops</name>\n{}\n</skill>", "스킬규칙".repeat(2_000));

    let mut messages = vec![
        system("Session rules."),
        AgentMessage::user(protected_policy.clone()),
        context_ack_message(),
        AgentMessage::user(format!("이전 작업 요청: {}", "이전맥락 ".repeat(200))),
        AgentMessage::assistant(format!("이전 작업 응답: {}", "이전결과 ".repeat(200)), Vec::new()),
        AgentMessage::user(latest_user.clone()),
        AgentMessage::sourced(Source::TaskNotification, pending_notif.clone()),
        AgentMessage::sourced(Source::Skill, skill_body.clone()),
    ];
    for i in 1..=10 {
        messages.extend(group(&format!("c{i}"), &format!("기록-{i}: {}{}", "é".repeat(5_500), "한글".repeat(400))));
    }
    let total_chars: usize = messages.iter().map(|m| m.text().chars().count()).sum();
    assert!(total_chars < PROMPT_TEXT_LIMIT, "fixture must stay below 150k Unicode chars while exceeding 150k UTF-8 bytes ({total_chars})");

    for active_turn in [true, false] {
        let archive = Arc::new(RecordingArchive::new());
        let model = Model::new(0, |piece, prompt| if piece == Piece::Note { Ok(format!("요약기록 {}", "가".repeat(1_500))) } else { usual(piece, prompt) });
        let mut compactor = writing(&model, PROVIDER_ID, NEON_WINDOW, false);
        let own = parts(&mut compactor);
        own.archive = archive.clone();
        own.skills = Some(Arc::new(KoreanSkill(skill_body.clone())));
        let output = compactor.compact(pass_over(&messages, active_turn)).await.expect("reducible ACP multibyte transcript must compact to fit");
        assert!(!output.skipped, "active_turn={active_turn}: compaction must not skip");
        assert_eq!(model.asked(Piece::Note).len(), 1, "active_turn={active_turn}");

        let replay_bytes = acp_fresh_replay_bytes(&output.messages);
        assert!(
            replay_bytes <= PROMPT_TEXT_LIMIT,
            "active_turn={active_turn}: compacted ACP fresh replay must fit {PROMPT_TEXT_LIMIT} UTF-8 bytes, got {replay_bytes}"
        );

        assert_eq!(output.messages[0].role(), Role::System);
        assert_eq!(output.messages[0].text(), "Session rules.");
        assert!(output.messages.iter().any(|m| m.text() == protected_policy), "active_turn={active_turn}: protected prefix must stay verbatim");
        assert!(output.messages.iter().any(|m| m.text() == latest_user), "active_turn={active_turn}: latest user request must stay verbatim");
        assert!(
            output.messages.iter().any(|m| m.source == Some(Source::TaskNotification) && m.text() == pending_notif),
            "active_turn={active_turn}: pending task notification must stay verbatim"
        );
        assert!(output.messages.iter().any(|m| m.source == Some(Source::CompactSummary)), "active_turn={active_turn}: summary must be present");
        assert!(
            output.messages.iter().any(|m| m.source == Some(Source::CompactExecutionRecovery)),
            "active_turn={active_turn}: omitted tool groups must carry an execution recovery reference"
        );
        let written = archive.written();
        assert!(!written.is_empty(), "active_turn={active_turn}: omitted execution must be archived, not silently deleted");
        for i in 1..=10 {
            let call_id = format!("c{i}");
            let marker = format!("기록-{i}:");
            let kept = output.messages.iter().any(|m| m.tool_call_id() == Some(call_id.as_str()) && m.text().contains(&marker));
            let archived = written.iter().any(|blob| blob.contains(&marker));
            assert!(kept || archived, "active_turn={active_turn}: tool group c{i} must be either kept or archived");
        }
    }
}

#[tokio::test]
async fn acp_antigravity_irreducible_mandatory_content_fails_before_summary_without_dropping_it() {
    use mixdog_agent::compact::messages::context_ack_message;

    // Sub-case A: a single multibyte latest user request under 150k chars and 1M tokens but over 150k UTF-8 bytes.
    let huge_latest = format!("최신 한국어 요청: {}", "한".repeat(52_000));
    assert!(huge_latest.chars().count() < PROMPT_TEXT_LIMIT);
    assert!(huge_latest.len() > PROMPT_TEXT_LIMIT);
    let single_oversized = vec![
        system("Session rules."),
        AgentMessage::user(format!("이전 대화: {}", "기록 ".repeat(300))),
        AgentMessage::assistant(format!("이전 응답: {}", "완료 ".repeat(300)), Vec::new()),
        AgentMessage::user(huge_latest),
    ];

    for active_turn in [true, false] {
        let model = Model::new(0, usual);
        let compactor = writing(&model, PROVIDER_ID, NEON_WINDOW, false);
        let req = pass_over(&single_oversized, active_turn);
        assert!(!compactor.reduces(&req).await, "active_turn={active_turn}: irreducible ACP replay must not report reduces=true");
        assert!(compactor.compact(req).await.is_err(), "active_turn={active_turn}: irreducible multibyte latest turn must fail");
        assert!(model.sent.lock().unwrap().is_empty(), "active_turn={active_turn}: irreducible ACP replay must fail before calling summary route");
    }

    // Sub-case B: each mandatory message fits individually, but protected prefix + latest user exceed 150k UTF-8 bytes together.
    // Where only an unanswered notification beside them is too much, it is quoted and its whole is in the archive.
    let notice = format!(
        "<task-notification>\n<task-id>job-mandatory</task-id>\n<status>completed</status>\n<summary>완료</summary>\n<result>\n{}\n</result>\n</task-notification>",
        "알".repeat(18_000)
    );
    for (each, fits) in [(26_000, false), (18_000, true)] {
        let protected_policy = format!("<system-reminder>\n{}\n</system-reminder>", "규".repeat(each));
        let latest_user = format!("요청: {}", "요".repeat(each));
        assert!(protected_policy.len() < PROMPT_TEXT_LIMIT && notice.len() < PROMPT_TEXT_LIMIT && latest_user.len() < PROMPT_TEXT_LIMIT);
        let combined_mandatory = vec![
            system("Session rules."),
            AgentMessage::user(protected_policy.as_str()),
            context_ack_message(),
            AgentMessage::user("이전 질문"),
            AgentMessage::assistant("이전 답변", Vec::new()),
            AgentMessage::user(latest_user.as_str()),
            AgentMessage::sourced(Source::TaskNotification, notice.as_str()),
        ];

        let model = Model::new(0, usual);
        let compactor = writing(&model, PROVIDER_ID, NEON_WINDOW, false);
        let out = compactor.compact(pass_over(&combined_mandatory, true)).await;
        assert_eq!(out.is_ok(), fits, "never by dropping the protected prefix or the request");
        let Ok(out) = out else {
            assert!(model.sent.lock().unwrap().is_empty(), "combined irreducible mandatory content must fail before calling summary route");
            continue;
        };
        let texts = texts(&out.messages);
        assert!(texts.contains(&protected_policy) && texts.contains(&latest_user) && acp_fresh_replay_bytes(&out.messages) <= PROMPT_TEXT_LIMIT);
        assert!(texts.iter().any(|text| text.contains("job-mandatory") && text.contains("; whole: line ")));
    }
}

#[tokio::test]
async fn acp_antigravity_resized_compactor_follows_seated_provider_for_replay_byte_limit() {
    use mixdog_agent::boundary::CompactSettings;
    use mixdog_agent::env::SeatedRoute;

    let huge_korean_latest = format!("최신 한국어 요청: {}", "한".repeat(52_000));
    let messages = vec![
        system("Session rules."),
        AgentMessage::user("이전 작업"),
        AgentMessage::assistant("이전 결과", Vec::new()),
        AgentMessage::user(huge_korean_latest.clone()),
    ];

    // Direction A: switching from openai to acp-antigravity must activate the 150KB ACP replay byte limit.
    let model = Model::new(0, usual);
    let openai_compactor = writing(&model, "openai", 1_048_576, false);
    let acp_seated = SeatedRoute {
        header: json!({ "provider": mixdog_ai::providers::antigravity_cli::PROVIDER_ID, "model": "gemini-4-neon" }).as_object().unwrap().clone(),
        settings: CompactSettings { auto: true, context_window: Some(1_048_576), token_calibration: 1.0, ..CompactSettings::default() },
    };
    let resized_to_acp = openai_compactor.resized(&acp_seated).expect("resized compactor for acp-antigravity");
    assert!(resized_to_acp.compact(pass_over(&messages, true)).await.is_err(), "resized acp-antigravity compactor must reject irreducible >150KB fresh replay");
    assert!(model.sent.lock().unwrap().is_empty(), "resized acp-antigravity compactor must fail before calling summary route");

    // Direction B: switching from acp-antigravity to anthropic must drop the ACP 150KB byte limit.
    let acp_compactor = writing(&model, PROVIDER_ID, 1_048_576, false);
    let anthropic_seated = SeatedRoute {
        header: json!({ "provider": "anthropic", "model": "claude-opus-4-6" }).as_object().unwrap().clone(),
        settings: CompactSettings { auto: true, context_window: Some(1_000_000), token_calibration: 1.0, ..CompactSettings::default() },
    };
    let resized_to_anthropic = acp_compactor.resized(&anthropic_seated).expect("resized compactor for anthropic");
    let anthropic_req = CompactRequest { budget_tokens: 150_000, reference_latest_attachments: false, ..pass_over(&messages, true) };
    let output = resized_to_anthropic.compact(anthropic_req).await.expect("resized non-ACP compactor must not enforce Antigravity's 150KB limit");
    assert!(output.messages.iter().any(|m| m.text() == huge_korean_latest), "non-ACP target must preserve the 156KB latest user turn");
}

/// A compactor's source that keeps the mark of an overflow, as the host's store does.
struct RoomFloor {
    inner: Arc<dyn HandoffSource>,
    failed_room: Arc<Mutex<Option<usize>>>,
    under_threshold: bool,
}

#[async_trait]
impl HandoffSource for RoomFloor {
    fn acp_handoff_room_floor(&self) -> Option<usize> {
        self.failed_room.lock().unwrap().map(|room| room.saturating_add(1))
    }
    fn record_acp_handoff_overflow(&self, available_room_bytes: usize) {
        let mut slot = self.failed_room.lock().unwrap();
        *slot = Some(slot.map_or(available_room_bytes, |cur| cur.max(available_room_bytes)));
    }
    fn clear_acp_handoff_overflow(&self) {
        *self.failed_room.lock().unwrap() = None;
    }
    fn triggered(&self, dropped_tokens: u64) -> bool {
        !self.under_threshold && self.inner.triggered(dropped_tokens)
    }
    async fn write(&self, work: Work<'_>) -> Result<Handoff, CompactError> {
        self.inner.write(work).await
    }
}

/// A session whose latest request leaves a replay just the room a short note needs.
struct Tight {
    in_turn: bool,
    model: Arc<Model>,
    note: Arc<Mutex<&'static str>>,
    failed_room: Arc<Mutex<Option<usize>>>,
    fullest: usize,
}

impl Tight {
    async fn new(in_turn: bool) -> Self {
        let note = Arc::new(Mutex::new("SHORT"));
        let model = Model::new(0, {
            let note = note.clone();
            move |piece, prompt| match piece {
                _ if *note.lock().unwrap() == "FAILS" => Err(SummaryFailure::Failed("transient failure".into())),
                Piece::Condense | Piece::Both => usual(piece, prompt),
                Piece::Recap => Ok("k|fact\nr".to_owned()),
                Piece::Merge => Ok(merged("m", &[])),
                Piece::Note => Ok((*note.lock().unwrap()).to_owned()),
            }
        });
        let mut tight = Self { in_turn, model, note, failed_room: Arc::default(), fullest: 140_000 };
        let mut over = PROMPT_TEXT_LIMIT;
        while over - tight.fullest > 1 {
            let pad = tight.fullest.midpoint(over);
            let fits = tight.compactor(PROVIDER_ID, false).compact(tight.pass(&Self::conversation(pad))).await.is_ok();
            *if fits { &mut tight.fullest } else { &mut over } = pad;
            *tight.failed_room.lock().unwrap() = None;
        }
        tight
    }

    /// One that has paid for a note that did not fit.
    async fn overflown(in_turn: bool) -> Self {
        let tight = Self::new(in_turn).await;
        *tight.note.lock().unwrap() = "TOO LONG BY A LITTLE";
        assert!(tight.compactor(PROVIDER_ID, false).compact(tight.pass(&tight.full())).await.is_err());
        tight
    }

    /// The pass of a turn, or the clear of a session that rests.
    fn pass<'a>(&self, messages: &'a [AgentMessage]) -> CompactRequest<'a> {
        let pass = pass_over(messages, self.in_turn);
        if self.in_turn { pass } else { CompactRequest { trigger: CompactTrigger::AutoClear, ..pass } }
    }

    fn compactor(&self, owner: &str, under_threshold: bool) -> FreshCompactor {
        let mut compactor = writing(&self.model, owner, NEON_WINDOW, false);
        let inner = compactor.summary.take().expect("a source");
        compactor.summary = Some(Arc::new(RoomFloor { inner, failed_room: self.failed_room.clone(), under_threshold }));
        compactor
    }

    fn conversation(pad: usize) -> Vec<AgentMessage> {
        let mut messages = vec![
            system("Session rules."),
            AgentMessage::user(format!("이전 대화: {}", "기록".repeat(2_000))),
            AgentMessage::assistant(format!("이전 응답: {}", "완료".repeat(2_000)), Vec::new()),
            AgentMessage::user(format!("요청: {}", "x".repeat(pad))),
        ];
        messages.extend(group("c1", "ok"));
        messages
    }

    fn full(&self) -> Vec<AgentMessage> {
        Self::conversation(self.fullest)
    }

    fn room(&self) -> Option<usize> {
        *self.failed_room.lock().unwrap()
    }

    fn calls(&self) -> usize {
        self.model.sent.lock().unwrap().len()
    }
}

/// What was written and does not fit beside the latest request marks the room there was; one that reached no model says nothing of
/// it, whether it failed or, of a conversation refused as too long, went on without.
#[tokio::test]
async fn a_note_that_does_not_fit_marks_the_room_there_was() {
    for refused in [true, false] {
        let tight = Tight::new(refused).await;
        *tight.note.lock().unwrap() = "FAILS";
        assert_eq!(tight.compactor(PROVIDER_ID, false).compact(tight.pass(&tight.full())).await.is_ok(), refused);
        assert_eq!(tight.room(), None, "nothing was written");
    }
    let short = "SHORT".len();
    let room = Tight::overflown(true).await.room().expect("marked");
    assert!((short..short + 200).contains(&room), "{room}");
}

/// The same conversation is not paid for again, in a turn or by a clear at rest, whether or not it leaves enough to summarize.
#[tokio::test]
async fn a_replay_too_full_for_what_was_written_is_not_paid_for_again() {
    for in_turn in [true, false] {
        let tight = Tight::overflown(in_turn).await;
        let (messages, paid) = (tight.full(), tight.calls());
        for under_threshold in [false, true] {
            let compactor = tight.compactor(PROVIDER_ID, under_threshold);
            assert!(!compactor.reduces(&tight.pass(&messages)).await, "in a turn: {in_turn}");
            assert!(compactor.compact(tight.pass(&messages)).await.is_err(), "in a turn: {in_turn}");
        }
        assert_eq!(tight.calls(), paid);
    }
}

/// With more room it is written again and the mark goes; a clear at rest is continued by nothing.
#[tokio::test]
async fn more_room_has_it_written_again_and_clears_the_mark() {
    for in_turn in [true, false] {
        let tight = Tight::overflown(in_turn).await;
        let improved = Tight::conversation(tight.fullest - 20);
        let out = tight.compactor(PROVIDER_ID, !in_turn).compact(tight.pass(&improved)).await.expect("the room is enough now");
        assert!(!out.skipped && acp_fresh_replay_bytes(&out.messages) <= PROMPT_TEXT_LIMIT);
        assert_eq!(out.messages.iter().any(|m| m.source == Some(Source::ActiveTurnContinuation)), in_turn);
        assert_eq!(tight.room(), None);
    }
}

/// The mark holds back no compaction the user asks for, and none on a route without the limit.
#[tokio::test]
async fn a_marked_room_holds_back_neither_the_user_nor_another_provider() {
    let tight = Tight::overflown(false).await;
    let messages = tight.full();
    let other = tight.compactor("anthropic", false).compact(tight.pass(&messages)).await.expect("no limit there");
    assert!(!other.skipped);

    *tight.failed_room.lock().unwrap() = Some(PROMPT_TEXT_LIMIT);
    *tight.note.lock().unwrap() = "SHORT";
    let manual = tight.compactor(PROVIDER_ID, false).compact(pass_over(&messages, false)).await.expect("the user's own");
    assert!(!manual.skipped && !manual.messages.iter().any(|m| m.source == Some(Source::ActiveTurnContinuation)));
    assert_eq!(tight.room(), None);
}
