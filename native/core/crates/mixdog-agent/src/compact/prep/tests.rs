use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use async_trait::async_trait;
use tokio::sync::Semaphore;

use super::*;
use crate::compact::history::Covered;
use crate::compact::kept::Kept;
use crate::env::{CompactOutput, CompactRequest};

fn conversation(turns: usize) -> Vec<AgentMessage> {
    use mixdog_core_api::domain::provider::{Content, Message};
    let mut messages = vec![AgentMessage::new(Message::new(Role::System, Content::Text("rules".to_owned().into())))];
    for i in 0..turns {
        messages.push(AgentMessage::user(format!("q{i}")));
        messages.push(AgentMessage::assistant(format!("a{i}"), Vec::new()));
    }
    messages
}

fn usage(output_tokens: u64) -> Usage {
    Usage { input_tokens: 10, output_tokens, ..Usage::default() }
}

/// What a session's compactor answers and writes.
struct Fake {
    /// The recaps a compaction now would have to write.
    unwritten: AtomicU64,
    /// Whether a fork can write the note.
    warm: bool,
    fails: AtomicBool,
    /// A part of the history fails.
    fails_in_part: AtomicBool,
    /// Each part written takes one; none: it is still being written.
    lets: Semaphore,
    written: Mutex<Vec<(Part, usize, bool)>>,
    /// What each part reports as it is answered, before it ends.
    answered: Option<Usage>,
    /// The conversation's rows cannot be read back.
    unreadable: AtomicBool,
}

#[derive(Clone)]
struct By(Arc<Fake>);

impl std::ops::Deref for By {
    type Target = Fake;
    fn deref(&self) -> &Fake {
        &self.0
    }
}

fn by(unwritten: u64, warm: bool, lets: usize) -> By {
    let (unwritten, lets) = (AtomicU64::new(unwritten), Semaphore::new(lets));
    let no = || AtomicBool::new(false);
    By(Arc::new(Fake { unwritten, warm, fails: no(), fails_in_part: no(), lets, written: Mutex::default(), answered: None, unreadable: no() }))
}

#[async_trait]
impl Compactor for By {
    fn estimate_tokens(&self, messages: &[AgentMessage]) -> u64 {
        messages.len() as u64 * 100
    }
    async fn reduces(&self, _: &CompactRequest<'_>) -> bool {
        true
    }
    async fn compact(&self, _: CompactRequest<'_>) -> Result<CompactOutput, CompactError> {
        unreachable!("only what is ahead of it is tested")
    }
    fn unwritten_tokens(&self, _: &[AgentMessage]) -> u64 {
        self.unwritten.load(Ordering::SeqCst)
    }
    fn said_digest(&self, messages: &[AgentMessage]) -> Option<u64> {
        if self.unreadable.load(Ordering::SeqCst) { None } else { digest(messages, None) }
    }
    fn can_prepare_summary(&self) -> Result<(), &'static str> {
        if self.warm { Ok(()) } else { Err("cold_cache") }
    }
    fn pin_summary(&self) -> Option<Arc<dyn Compactor>> {
        Some(Arc::new(self.clone()))
    }
    async fn prepare_summary(
        &self,
        part: Part,
        messages: &[AgentMessage],
        ahead: Option<&HeldHistory>,
        by: &Preparation,
    ) -> Option<Result<Handoff, CompactError>> {
        self.written.lock().unwrap().push((part, messages.len(), ahead.is_some()));
        if let Some(usage) = &self.answered {
            by.spent.push(SummarySpend {
                usage: usage.clone(),
                input_excludes_cache: false,
                route: None,
                fast: false,
                effort: None,
                response_model: None,
                cache_strategy: None,
                duration_ms: None,
            });
        }
        self.lets.acquire().await.unwrap().forget();
        if self.fails.load(Ordering::SeqCst) {
            return Some(Err(CompactError::Failed("no".into())));
        }
        let (kept, covers) = match part {
            Part::History => (Kept::default(), Some(Covered { rows: messages.len(), answers: 0, digest: 7 })),
            Part::Note => (Kept { note: "held".into(), ..Kept::default() }, None),
        };
        let failed = part == Part::History && self.fails_in_part.load(Ordering::SeqCst);
        Some(Ok(Handoff { kept, failed, covers, usage: Some(usage(5)), input_excludes_cache: false, summary_ms: 7.0, route: None }))
    }
}

const LIMITS: PrepLimits = PrepLimits { trigger_tokens: 170_000, overrun_tokens: 10_000 };
/// A prompt within the lead of the note.
const NEAR: u64 = 156_000;

fn at<'a>(messages: &'a [AgentMessage], by: &'a By) -> SwapPoint<'a> {
    SwapPoint { session: "s", messages, provider: "p", model: "m", limits: LIMITS, by }
}

/// Until every started part has ended and is billed.
async fn ended(prep: &SummaryPrep, parts: usize) -> Vec<PrepBill> {
    let mut bills = Vec::new();
    while bills.len() < parts {
        tokio::task::yield_now().await;
        bills.extend(prep.bills("s"));
    }
    bills
}

fn parts(by: &By) -> Vec<Part> {
    by.written.lock().unwrap().iter().map(|(part, ..)| *part).collect()
}

/// The history starts earlier the more of it has no recap, the note with the last requests before the trigger, and neither in a
/// conversation far from it. No cache is needed for the history, and one whose text all stays needs none.
#[tokio::test]
async fn each_part_starts_as_early_as_it_takes_and_neither_far_from_the_trigger() {
    let messages = conversation(3);
    for (unwritten, warm, prompt, started) in [
        (80_000, true, 100_000, &[][..]),
        (80_000, true, 130_000, &[Part::History]),
        (8_000, true, 130_000, &[]),
        (8_000, true, NEAR, &[Part::History, Part::Note]),
        (8_000, false, NEAR, &[Part::History]),
        (0, true, NEAR, &[Part::Note]),
        (0, false, NEAR, &[]),
        (8_000, true, 170_000, &[]),
    ] {
        let (prep, by) = (SummaryPrep::new(), by(unwritten, warm, 9));
        assert_eq!(prep.settled(&at(&messages, &by), prompt, false), !started.is_empty(), "{unwritten} {warm} {prompt}");
        ended(&prep, started.len()).await;
        let mut written = parts(&by);
        written.sort_by_key(|part| *part == Part::Note);
        assert_eq!(written, started, "{unwritten} {warm} {prompt}");
    }
}

/// Whatever the limit, a part starts at least a request ahead and at most a quarter of the trigger, and room past the trigger
/// is lead it does not need.
#[test]
fn the_lead_follows_the_growth_the_room_and_the_missing_recaps() {
    for trigger_tokens in [20_000, 100_000, 400_000, 900_000] {
        for growth in [500, 3_000, 30_000, 90_000] {
            for overrun_tokens in [0, 25_000] {
                let limits = PrepLimits { trigger_tokens, overrun_tokens };
                let (few, many) = (limits.lead_tokens(growth, 0), limits.lead_tokens(growth, 100_000));
                assert!(growth <= few && few <= many && many <= growth.max(trigger_tokens / 4).max(growth), "{trigger_tokens} {growth}: {few} {many}");
                assert!(PrepLimits { overrun_tokens: 0, ..limits }.lead_tokens(growth, 0) >= few);
            }
        }
    }
}

/// Both parts are taken with what came since; a rewrite of what they cover or another route discards them.
#[tokio::test]
async fn the_swap_takes_what_is_held_and_a_changed_prefix_or_route_discards_it() {
    let messages = conversation(3);
    let mut later = messages.clone();
    later.extend([AgentMessage::assistant("reply", Vec::new()), AgentMessage::user("next")]);
    let by = by(8_000, true, 99);
    let prep = SummaryPrep::new();
    assert!(prep.settled(&at(&messages, &by), NEAR, false));
    let taken = prep.take(&at(&later, &by)).await.expect("held");
    let note = taken.note.expect("the note");
    assert_eq!((note.text.as_str(), note.anchor, taken.summary_ms), ("held", messages.len(), 7.0));
    assert_eq!(taken.history.map(|history| (history.covers.rows, history.covers.digest)), Some((messages.len(), 7)));
    assert!(!prep.holds(), "taken once");
    assert_eq!(prep.bills("s").len(), 2, "billed when written");

    let mut edited = later.clone();
    edited[1] = AgentMessage::user("edited");
    for changed in [at(&edited, &by), at(&messages[..3], &by), SwapPoint { provider: "other", ..at(&later, &by) }] {
        assert!(prep.settled(&at(&messages, &by), NEAR, false));
        assert!(prep.take(&changed).await.is_none());
        assert!(!prep.holds());
    }
}

/// What a run holds is swapped in over the same messages rebuilt from their stored rows, as the next send reads them.
#[tokio::test]
async fn a_part_written_in_a_run_swaps_in_over_the_rows_rebuilt_at_the_next_send() {
    use crate::message::ToolKind;
    use crate::message_row::{message_of, row_of};
    use mixdog_core_api::domain::provider::ToolCall;
    let call = ToolCall { id: "c1".into(), name: "read".into(), arguments: serde_json::json!({ "path": "a.rs", "lines": 20 }), native_type: None };
    let mut held = conversation(2);
    held.push(AgentMessage::user("read it"));
    held.push(AgentMessage::assistant("reading", vec![call]));
    held.push(AgentMessage::tool_text("c1", "fn main() {}", ToolKind::Normal));
    held.push(AgentMessage::assistant("done", Vec::new()));
    let rebuilt: Vec<AgentMessage> = held.iter().map(|message| message_of(&row_of(message)).expect("a stored row")).collect();
    let (prep, by) = (SummaryPrep::new(), by(0, true, 9));
    assert!(prep.settled(&at(&held, &by), NEAR, false));
    let taken = prep.take(&at(&rebuilt, &by)).await.expect("the rebuilt conversation is the one summarized");
    assert_eq!(taken.note.map(|note| note.anchor), Some(rebuilt.len()));
}

fn with_results(messages: &[AgentMessage], count: usize) -> Vec<AgentMessage> {
    use crate::message::ToolKind;
    use mixdog_core_api::domain::provider::ToolCall;
    let mut out = messages.to_vec();
    for n in 0..count {
        let call = ToolCall { id: format!("c{n}"), name: "read".into(), arguments: serde_json::json!({}), native_type: None };
        out.extend([AgentMessage::assistant("", vec![call]), AgentMessage::tool_text(&format!("c{n}"), "ok", ToolKind::Normal)]);
    }
    out
}

/// A note more results followed than go beside it is written once more from the newer place, and goes when they are too many. A
/// history goes on from what is held once a stretch more has to leave.
#[tokio::test]
async fn an_outgrown_note_is_written_again_and_a_history_is_brought_up_to_date() {
    let messages = conversation(3);
    let (prep, by) = (SummaryPrep::new(), by(8_000, true, 99));
    assert!(prep.settled(&at(&messages, &by), NEAR, false));
    ended(&prep, 2).await;
    let some = with_results(&messages, 10);
    by.unwritten.store(9_000, Ordering::SeqCst);
    assert!(!prep.settled(&at(&some, &by), NEAR, false), "both still go with it");
    let more = with_results(&messages, 11);
    by.unwritten.store(9_500, Ordering::SeqCst);
    assert!(prep.settled(&at(&more, &by), NEAR, false));
    ended(&prep, 2).await;
    let mut again = by.written.lock().unwrap()[2..].to_vec();
    again.sort_by_key(|(part, ..)| *part == Part::Note);
    assert_eq!(again, [(Part::History, more.len(), true), (Part::Note, more.len(), false)]);
    let many = with_results(&messages, 40);
    assert!(!prep.settled(&at(&many, &by), NEAR, false), "written again once only");
    let taken = prep.take(&at(&many, &by)).await.expect("the history");
    assert!(taken.history.is_some() && taken.note.is_none());
}

/// What was written for a rest is held over later turns while it fits, and not written in its place far from the trigger.
#[tokio::test]
async fn an_outgrown_rest_note_is_not_written_again_far_from_the_trigger() {
    let messages = conversation(3);
    for (prompt, starts) in [(50_000, false), (NEAR, true)] {
        let (prep, by) = (SummaryPrep::new(), by(0, true, 9));
        assert!(prep.idle(&at(&messages, &by), &|| true));
        ended(&prep, 1).await;
        assert!(!prep.settled(&at(&messages, &by), prompt, false), "it still fits");
        assert_eq!(prep.settled(&at(&with_results(&messages, 11), &by), prompt, false), starts, "at {prompt}");
        assert_eq!(prep.holds(), starts, "at {prompt}");
    }
}

/// A request leaves past the trigger only while a part that goes with the conversation is being written and the session has
/// room to run on in; what came meanwhile is kept behind it.
#[tokio::test]
async fn a_session_runs_on_only_while_something_is_being_written() {
    let messages = conversation(3);
    let mut later = messages.clone();
    later.push(AgentMessage::assistant("reply", Vec::new()));
    let (trigger, most) = (LIMITS.trigger_tokens, LIMITS.trigger_tokens + LIMITS.overrun_tokens);
    let (prep, by) = (SummaryPrep::new(), by(0, true, 0));
    assert!(!prep.runs_on(&at(&later, &by), trigger), "none is being written");
    assert!(prep.settled(&at(&messages, &by), NEAR, false));
    assert!(prep.runs_on(&at(&later, &by), most - 1));
    assert!(!prep.runs_on(&at(&later, &by), most), "no room left");
    let none = PrepLimits { overrun_tokens: 0, ..LIMITS };
    assert!(!prep.runs_on(&SwapPoint { limits: none, ..at(&later, &by) }, trigger), "no room at all");
    assert!(prep.holds(), "it is waited for instead");
    by.lets.add_permits(1);
    let taken = prep.take(&at(&later, &by)).await.expect("held");
    assert_eq!(taken.note.map(|note| note.anchor), Some(messages.len()));

    by.fails.store(true, Ordering::SeqCst);
    by.lets.add_permits(1);
    assert!(prep.settled(&at(&messages, &by), NEAR, false));
    assert!(prep.take(&at(&later, &by)).await.is_none());
    assert!(!prep.runs_on(&at(&later, &by), trigger), "a failed one lets no request go on");
}

/// Two failures in a row stop a part of the session, not the other one; one written clears its count.
#[tokio::test]
async fn failures_in_a_row_stop_a_part() {
    let messages = conversation(3);
    let (prep, by) = (SummaryPrep::new(), by(0, true, 99));
    let run = async |fails: bool| {
        by.fails.store(fails, Ordering::SeqCst);
        let started = prep.settled(&at(&messages, &by), NEAR, false);
        prep.take(&at(&messages, &by)).await;
        started
    };
    for (fails, starts) in [(true, true), (false, true), (true, true), (true, true), (false, false)] {
        assert_eq!(run(fails).await, starts);
    }
    by.unwritten.store(8_000, Ordering::SeqCst);
    assert!(run(false).await, "the history still starts");
    assert_eq!(parts(&by).last(), Some(&Part::History));
}

/// A history a part of which failed is held, and counts as a failure: after two in a row none goes on from it, whatever grows.
#[tokio::test]
async fn a_history_that_failed_in_part_is_held_and_counted() {
    let messages = conversation(3);
    let (prep, by) = (SummaryPrep::new(), by(8_000, false, 99));
    by.fails_in_part.store(true, Ordering::SeqCst);
    for started in [true, true, false, false] {
        assert_eq!(prep.settled(&at(&messages, &by), NEAR, false), started);
        ended(&prep, usize::from(started)).await;
        assert!(prep.holds());
        by.unwritten.fetch_add(2_000, Ordering::SeqCst);
    }
    assert!(!prep.idle(&at(&messages, &by), &|| true));
    assert!(prep.take(&at(&messages, &by)).await.expect("held").history.is_some());
}

/// Whatever ends a part, its spend reaches the bills: one finished but let go before anyone took it in, one stopped in flight
/// for the requests it got answers to, and after a close the recorder.
#[tokio::test]
async fn every_spend_is_billed_however_it_ends() {
    let messages = conversation(3);
    let prep = SummaryPrep::new();
    let writes = by(0, true, 1);
    assert!(prep.settled(&at(&messages, &writes), NEAR, false));
    let finished = ended(&prep, 1).await;
    prep.cancel("s", "closed");
    assert_eq!(finished[0].usage.as_ref().map(|usage| usage.output_tokens), Some(5));

    let stuck = || {
        let mut fake = by(0, true, 0);
        Arc::get_mut(&mut fake.0).unwrap().answered = Some(usage(3));
        fake
    };
    let written = async |by: &By| {
        while by.written.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
    };
    let by = stuck();
    assert!(prep.settled(&at(&messages, &by), NEAR, false));
    written(&by).await;
    prep.cancel("s", "closed");
    assert!(!prep.holds());
    assert_eq!(ended(&prep, 1).await[0].usage, Some(usage(3)), "what the answered request reported");
    assert!(!prep.unbilled());

    let by = stuck();
    assert!(prep.settled(&at(&messages, &by), NEAR, false));
    written(&by).await;
    let recorded: Arc<Mutex<Vec<Usage>>> = Arc::default();
    let into = recorded.clone();
    prep.close("s", Box::new(move |spends| into.lock().unwrap().extend(spends.into_iter().map(|spend| spend.usage))));
    while recorded.lock().unwrap().is_empty() {
        tokio::task::yield_now().await;
    }
    assert_eq!(*recorded.lock().unwrap(), [usage(3)], "the stopped one's, once its task ended");
    assert!(!prep.unbilled() && prep.bills("s").is_empty(), "nothing left for a next run");
}

/// What a resting chat had written stands until the limit is near, however much was said since.
#[tokio::test]
async fn a_rests_history_is_not_brought_up_to_date_far_from_the_trigger() {
    let messages = conversation(3);
    let (prep, by) = (SummaryPrep::new(), by(8_000, false, 9));
    assert!(prep.idle(&at(&messages, &by), &|| true));
    ended(&prep, 1).await;
    by.unwritten.store(30_000, Ordering::SeqCst);
    for (prompt, starts) in [(50_000, false), (53_000, false), (NEAR, true)] {
        assert_eq!(prep.settled(&at(&messages, &by), prompt, false), starts, "at {prompt}");
        assert!(prep.holds());
    }
}

/// A history held since the last compaction is brought up to a rest and stays held after it.
#[tokio::test]
async fn a_rest_goes_on_from_the_history_held_and_leaves_it() {
    let messages = conversation(3);
    let (prep, by) = (SummaryPrep::new(), by(8_000, false, 9));
    assert!(prep.settled(&at(&messages, &by), NEAR, false));
    ended(&prep, 1).await;
    by.unwritten.store(30_000, Ordering::SeqCst);
    assert!(prep.idle(&at(&messages, &by), &|| true));
    ended(&prep, 1).await;
    assert_eq!(*by.written.lock().unwrap(), [(Part::History, messages.len(), false), (Part::History, messages.len(), true)]);
    prep.drop_idle("s");
    assert!(prep.holds());
}

/// Two states nobody can read are not the same one.
#[tokio::test]
async fn nothing_stands_for_a_conversation_that_cannot_be_read() {
    let messages = conversation(3);
    let (prep, by) = (SummaryPrep::new(), by(8_000, true, 9));
    by.unreadable.store(true, Ordering::SeqCst);
    assert!(!prep.settled(&at(&messages, &by), NEAR, false));
    by.unreadable.store(false, Ordering::SeqCst);
    assert!(prep.settled(&at(&messages, &by), NEAR, false));
    by.unreadable.store(true, Ordering::SeqCst);
    assert!(prep.take(&at(&messages, &by)).await.is_none());
}

/// At the end of the app a part in flight has ended, and what it spent is recorded, once the stop returns.
#[tokio::test]
async fn a_stop_ends_what_is_in_flight() {
    let messages = conversation(3);
    let (prep, mut by) = (SummaryPrep::new(), by(0, true, 0));
    Arc::get_mut(&mut by.0).unwrap().answered = Some(usage(3));
    assert!(prep.settled(&at(&messages, &by), NEAR, false));
    while by.written.lock().unwrap().is_empty() {
        tokio::task::yield_now().await;
    }
    // Also of one that was let go just before.
    prep.cancel("s", "closed");
    assert!(prep.ending() && !prep.holds());
    prep.stop("s").await;
    assert!(!prep.ending() && prep.unbilled());
}

/// A tool result after the anchor whose call came before it cannot be split from it.
#[test]
fn a_split_tool_pair_is_found() {
    let messages = with_results(&[AgentMessage::user("go")], 1);
    assert!(splits_tool_pair(&messages, 2));
    assert!(!splits_tool_pair(&messages, 1));
    assert!(!splits_tool_pair(&messages, 3));
}
