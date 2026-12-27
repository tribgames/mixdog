//! The prompt editor over real decoder output: bytes become `(input, key)` events through `mixdog_term::Decoder`, as the run
//! loop feeds them. Ports of `draft-override.test.mjs` and `skill-mention-caret.test.mjs` plus the dispatch rules of
//! `key-handler.mjs`.

use std::cell::Cell;
use std::sync::OnceLock;
use std::time::Instant;

use mixdog_js::JsRegex;
use mixdog_term::{Decoder, InputEvent};

use super::*;
use crate::editor::editing::slice16_from;

// One clock per test thread: the tests run in parallel and each moves its own time.
thread_local! {
    static NOW: Cell<u64> = const { Cell::new(1_000_000) };
}

fn test_clock() -> u64 {
    NOW.with(Cell::get)
}

#[derive(Default)]
struct Recorder {
    draft_changes: Vec<String>,
    carets: Vec<usize>,
    submits: Vec<String>,
    submit_accepts: Option<bool>,
    accepts: Vec<(String, usize)>,
    cancels: Vec<String>,
    navs: Vec<PaletteNav>,
    escapes: Vec<(String, EscapePhase)>,
    interrupt_restore: Option<String>,
    restore_answer: bool,
    restore_requests: usize,
    history_answer: Option<String>,
    history_calls: Vec<(HistoryDirection, String, bool)>,
    paste_reply: Option<PasteReply>,
    pastes: Vec<(String, PasteSource)>,
    grid_selection: bool,
    /// Complete `$name` mentions with this skill (the skill palette of the app).
    skill: Option<&'static str>,
}

impl PromptCallbacks for Recorder {
    fn on_submit(&mut self, text: &str) -> bool {
        self.submits.push(text.to_owned());
        self.submit_accepts.unwrap_or(true)
    }
    fn on_draft_change(&mut self, value: &str) {
        self.draft_changes.push(value.to_owned());
    }
    fn on_caret_change(&mut self, cursor: usize) {
        self.carets.push(cursor);
    }
    fn on_interrupt(&mut self, _value: &str) -> Option<String> {
        self.interrupt_restore.clone()
    }
    fn on_escape(&mut self, value: &str, phase: EscapePhase) -> bool {
        self.escapes.push((value.to_owned(), phase));
        false
    }
    fn on_command_palette_navigate(&mut self, nav: PaletteNav) {
        self.navs.push(nav);
    }
    fn on_command_palette_accept(&mut self, value: &str, cursor: usize) -> PaletteReply {
        self.accepts.push((value.to_owned(), cursor));
        match self.skill.and_then(|name| complete_skill_mention(value, name, cursor)) {
            Some((value, cursor)) => PaletteReply::Draft { value, cursor },
            None => PaletteReply::Declined,
        }
    }
    fn on_command_palette_cancel(&mut self, value: &str) {
        self.cancels.push(value.to_owned());
    }
    fn on_command_palette_complete(&mut self, value: &str, cursor: usize) -> PaletteReply {
        match self.skill.and_then(|name| complete_skill_mention(value, name, cursor)) {
            Some((value, cursor)) => PaletteReply::Draft { value, cursor },
            None => PaletteReply::Accepted,
        }
    }
    fn on_restore_queued(&mut self, _request: &RestoreRequest) -> bool {
        self.restore_requests += 1;
        self.restore_answer
    }
    fn on_history_navigate(&mut self, direction: HistoryDirection, value: &str, empty_draft: bool) -> Option<String> {
        self.history_calls.push((direction, value.to_owned(), empty_draft));
        self.history_answer.clone()
    }
    fn on_paste_text(&mut self, text: &str, source: PasteSource) -> PasteReply {
        self.pastes.push((text.to_owned(), source));
        self.paste_reply.clone().unwrap_or(PasteReply::Fallback)
    }
    fn grid_selection_active(&mut self) -> bool {
        self.grid_selection
    }
}

/// `MENTION_TAIL` and `skillMentionQuery` of `app/skill-mention-palette.mjs`, the palette the caret tests wire in: the mention
/// being typed before the caret, as (start, end).
fn skill_mention_query(value: &str, caret: usize) -> Option<(usize, usize)> {
    static TAIL: OnceLock<JsRegex> = OnceLock::new();
    let tail = TAIL.get_or_init(|| JsRegex::new_static(r#"(^|[\s([{"'`])\$([a-z0-9][a-z0-9-]{0,63})?$"#, ""));
    let end = caret.min(mixdog_js::utf16_len(value));
    let head = slice16(value, 0, end);
    let caps = tail.captures(head)?;
    let whole = caps.range();
    let start = mixdog_js::utf16_len(&head[..whole.start]) + mixdog_js::utf16_len(caps.get(1)?);
    Some((start, end))
}

/// `completeSkillMention`: the `$fragment` before the caret becomes `$name `, the rest is kept, the caret lands after it.
fn complete_skill_mention(value: &str, name: &str, caret: usize) -> Option<(String, usize)> {
    let (start, end) = skill_mention_query(value, caret)?;
    let head = format!("{}${} ", slice16(value, 0, start), name);
    let cursor = mixdog_js::utf16_len(&head);
    Some((format!("{}{}", head, slice16_from(value, end)), cursor))
}

struct Harness {
    editor: PromptEditor,
    rec: Recorder,
    props: PromptProps,
    decoder: Decoder,
}

impl Harness {
    fn new(initial: &str) -> Self {
        NOW.with(|now| now.set(1_000_000));
        let mut harness = Self {
            editor: PromptEditor::with_clock(initial, test_clock),
            rec: Recorder::default(),
            props: PromptProps { raw_mode_supported: true, ..PromptProps::default() },
            decoder: Decoder::new(),
        };
        harness.editor.mount(&mut harness.rec);
        harness
    }

    /// Feeds raw terminal bytes; each decoded key goes through the handler, then the input batch ends.
    fn feed(&mut self, bytes: &str) {
        for event in self.decoder.feed(bytes.as_bytes(), Instant::now()) {
            match event {
                InputEvent::Key { input, key } => self.editor.handle_key(&input, &key, &self.props, &mut self.rec),
                InputEvent::Paste(text) => self.editor.handle_paste(&text, &self.props, &mut self.rec),
                InputEvent::Mouse(_) | InputEvent::Focus(_) => {}
            }
        }
        self.editor.end_input_batch();
    }

    /// One `(input, key)` event built by hand, for sequences whose decoded form is the decoder's business.
    fn press(&mut self, input: &str, flags: KeyFlags) {
        self.editor.handle_key(input, &flags, &self.props, &mut self.rec);
    }

    fn type_all(&mut self, text: &str) {
        for ch in text.chars() {
            self.feed(&ch.to_string());
        }
    }

    fn advance(&mut self, ms: u64) {
        NOW.with(|now| now.set(now.get() + ms));
    }

    fn value(&self) -> &str {
        self.editor.value()
    }

    fn cursor(&self) -> usize {
        self.editor.draft().cursor
    }
}

// ---- draft-override.test.mjs ----

// ---- skill-mention-caret.test.mjs ----

// ---- key-handler.mjs ----

#[test]
fn typing_inserts_at_the_caret_and_reports_value_and_caret() {
    let mut h = Harness::new("");
    h.type_all("hi");
    h.feed("\x1b[D");
    h.feed("X");
    assert_eq!((h.value(), h.cursor()), ("hXi", 2));
    assert_eq!(h.rec.draft_changes, ["h", "hi", "hXi"]);
    assert_eq!(h.rec.carets, [0, 1, 2, 1, 2]);
    assert_eq!(h.editor.take_render_request(), RenderRequest::Immediate);
    assert_eq!(h.editor.take_render_request(), RenderRequest::None);
}

#[test]
fn enter_submits_and_clears_and_the_gate_blocks_a_second_return_of_the_same_batch() {
    let mut h = Harness::new("send it");
    let enter = KeyFlags { return_key: true, ..KeyFlags::default() };
    h.press("", enter.clone());
    h.press("", enter);
    assert_eq!(h.rec.submits, ["send it"]);
    assert_eq!(h.value(), "");
    h.editor.end_input_batch();
    h.feed("again");
    h.feed("\r");
    assert_eq!(h.rec.submits, ["send it", "again"]);
}

#[test]
fn a_blank_draft_is_not_submitted_and_a_refused_submit_keeps_the_draft() {
    let mut h = Harness::new("   ");
    h.feed("\r");
    assert!(h.rec.submits.is_empty());
    let mut h = Harness::new("keep me");
    h.rec.submit_accepts = Some(false);
    h.feed("\r");
    assert_eq!(h.rec.submits, ["keep me"]);
    assert_eq!(h.value(), "keep me");
    h.feed("\r");
    assert_eq!(h.rec.submits.len(), 2, "the gate was released by the refusal");
}

#[test]
fn newline_chords_and_the_backslash_enter() {
    let mut h = Harness::new("a");
    h.press("", KeyFlags { return_key: true, shift: true, ..KeyFlags::default() });
    h.feed("b");
    h.press("\n", KeyFlags::default());
    h.feed("c");
    h.press("\x1b[13;5u", KeyFlags::default());
    assert_eq!(h.value(), "a\nb\nc\n");
    assert!(h.rec.submits.is_empty());
    let mut h = Harness::new("line\\");
    // A bare Enter event carries no text of its own; a decoded CR is raw Enter text, which takes the submit-chunk path
    // before the backslash rule, in Node as here.
    h.press("", KeyFlags { return_key: true, ..KeyFlags::default() });
    assert_eq!((h.value(), h.cursor()), ("line\n", 5));
    assert!(h.rec.submits.is_empty());
    let mut h = Harness::new("x");
    h.press("\x1b[13;9u", KeyFlags::default());
    h.press("\x1b[27;3;13~", KeyFlags::default());
    assert_eq!(h.value(), "x\n", "an uncommon modifier is consumed, Alt+Enter is a newline");
}

#[test]
fn terminal_reports_and_discarded_controls_never_type() {
    let mut h = Harness::new("");
    h.press("\x1b[<64;55;22M", KeyFlags::default());
    h.press("[<0;1;1m", KeyFlags::default());
    h.press("\x1b[?7u", KeyFlags::default());
    h.press("\0", KeyFlags::default());
    h.press("\x1b[32;5u", KeyFlags::default());
    assert_eq!(h.value(), "");
    h.press("a\x1b[<0;1;1Mb", KeyFlags::default());
    assert_eq!(h.value(), "", "an input carrying a mouse report is dropped whole");
}

#[test]
fn a_multi_line_chunk_is_a_paste_and_the_clipboard_shortcut_asks_the_callback() {
    let mut h = Harness::new("");
    h.editor.handle_key("a\r\nb\nc", &KeyFlags::default(), &h.props, &mut h.rec);
    assert_eq!(h.value(), "a\nb\nc");
    assert_eq!(h.rec.pastes, [("a\nb\nc".to_owned(), PasteSource::PasteFallback)]);
    h.rec.paste_reply = Some(PasteReply::Insert("[image 1]".into()));
    h.feed("\x16");
    assert_eq!(h.rec.pastes.last(), Some(&(String::new(), PasteSource::ClipboardShortcut)));
    assert!(h.value().ends_with("[image 1]"));
    h.rec.paste_reply = Some(PasteReply::Drop);
    let before = h.value().to_owned();
    h.feed("\x1b[200~dropped\x1b[201~");
    assert_eq!(h.value(), before);
    h.rec.paste_reply = None;
    h.feed("\x1b[200~kept\x1b[201~");
    assert!(h.value().ends_with("kept"));
}

#[test]
fn up_on_the_first_line_restores_queued_messages_before_history() {
    let mut h = Harness::new("");
    h.props.has_queued_messages = true;
    h.rec.restore_answer = true;
    h.feed("\x1b[A");
    assert_eq!(h.rec.restore_requests, 1);
    assert!(h.rec.history_calls.is_empty());
    h.rec.restore_answer = false;
    h.feed("\x1b[A");
    assert_eq!(h.rec.history_calls.len(), 1);
}

#[test]
fn escape_priority_overlays_selection_interrupt_queue_then_the_double_press() {
    let mut h = Harness::new("draft");
    h.props.command_palette_active = true;
    h.feed("\x1b");
    assert_eq!(h.rec.cancels, ["draft"]);
    h.props.command_palette_active = false;

    // A selection collapses first.
    h.feed("\x01");
    h.feed("\x1b");
    assert_eq!(h.editor.draft().selection_anchor, None);
    assert!(h.rec.escapes.is_empty());

    // Idle with a draft: arm, then clear on the second press inside the window.
    h.feed("\x1b");
    assert_eq!(h.rec.escapes.last(), Some(&("draft".to_owned(), EscapePhase::ClearArm)));
    assert_ne!(h.editor.escape_clear_armed_at(), 0);
    h.advance(300);
    h.feed("\x1b");
    assert_eq!(h.rec.escapes.last(), Some(&("draft".to_owned(), EscapePhase::Clear)));
    assert_eq!(h.value(), "");

    // Active work wins over everything and restores the submitted prompt into an empty box only.
    h.props.interrupt_active = true;
    h.rec.interrupt_restore = Some("restored".into());
    h.feed("\x1b");
    assert_eq!(h.value(), "restored");
    h.feed("\x01");
    h.feed("x");
    h.feed("\x1b");
    assert_eq!(h.value(), "x", "the typed draft is kept");
}

#[test]
fn an_empty_draft_with_history_arms_then_opens_the_message_selector() {
    let mut h = Harness::new("");
    h.props.has_messages = true;
    h.feed("\x1b");
    h.advance(100);
    h.feed("\x1b");
    let phases: Vec<EscapePhase> = h.rec.escapes.iter().map(|(_, phase)| *phase).collect();
    assert_eq!(phases, [EscapePhase::Before, EscapePhase::SelectArm, EscapePhase::Before, EscapePhase::Select]);
    h.props.has_queued_messages = true;
    h.rec.restore_answer = true;
    h.feed("\x1b");
    assert_eq!(h.rec.restore_requests, 1);
    assert_eq!(h.editor.escape_clear_armed_at(), 0);
}

#[test]
fn korean_and_emoji_are_deleted_by_grapheme() {
    let mut h = Harness::new("a\u{d55c}\u{1F1F0}\u{1F1F7}");
    h.feed("\x7f");
    assert_eq!(h.value(), "a\u{d55c}");
    h.feed("\x7f");
    assert_eq!(h.value(), "a");
}

// ---- cursor anchor and mouse ----
