//! Pure prompt-editor helpers (`components/prompt-input/edit-helpers.mjs`): hint colour, insert, pasted-text
//! normalisation, the arrow-key caret targets, Backspace/Delete, and modified-Enter (kitty / modifyOtherKeys) recognition.

use std::sync::OnceLock;

use mixdog_js::JsRegex;
use mixdog_tui_style::Key;

use super::draft::Draft;
use super::editing::{
    delete_selected_text, len16, next_offset, next_word_offset, previous_offset, previous_word_offset, replace_selection, selection_range, splice16,
};

/// How a hint under the prompt is toned.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HintTone {
    #[default]
    Info,
    Error,
    Warn,
    Cancel,
    Plain,
}

impl HintTone {
    /// The tone a caller names with a word; an unknown word is `Info`.
    pub fn parse(tone: &str) -> Self {
        match tone {
            "error" => Self::Error,
            "warn" => Self::Warn,
            "cancel" => Self::Cancel,
            "plain" => Self::Plain,
            _ => Self::Info,
        }
    }
}

/// The theme colour of a hint.
pub fn hint_color(tone: HintTone) -> Key {
    match tone {
        HintTone::Error => Key::Error,
        HintTone::Warn | HintTone::Cancel => Key::Warning,
        HintTone::Plain => Key::Subtle,
        HintTone::Info => Key::Inactive,
    }
}

/// Inserts `input` over the selection or at the caret; an empty input leaves the draft as it is.
pub fn insert_text(draft: &Draft, input: &str) -> Draft {
    if input.is_empty() { draft.clone() } else { replace_selection(draft, input) }
}

/// `String(text).replace(/\r\n?/g, '\n')`
pub fn normalize_pasted_text(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// The text before the single line break that ends `text`, or none when `text` does not end with a line break or has
/// another one inside.
pub fn single_trailing_line_break_prefix(text: &str) -> Option<String> {
    let normalized = normalize_pasted_text(text);
    let prefix = normalized.strip_suffix('\n')?;
    if prefix.contains('\n') { None } else { Some(prefix.to_owned()) }
}

/// The caret target of a Left press. A plain press collapses a live selection to its near edge; otherwise the caret steps one
/// word (`word`, the Ctrl/Meta chord) or one character. `extend` (Shift) keeps growing the selection instead.
pub fn left_arrow_offset(draft: &Draft, word: bool, extend: bool) -> usize {
    let range = if word || extend { None } else { selection_range(draft) };
    match range {
        Some(range) => range.start,
        None if word => previous_word_offset(&draft.value, draft.cursor),
        None => previous_offset(&draft.value, draft.cursor),
    }
}

pub fn right_arrow_offset(draft: &Draft, word: bool, extend: bool) -> usize {
    let range = if word || extend { None } else { selection_range(draft) };
    match range {
        Some(range) => range.end,
        None if word => next_word_offset(&draft.value, draft.cursor),
        None => next_offset(&draft.value, draft.cursor),
    }
}

/// Backspace: deletes a live selection, else the grapheme before the caret.
pub fn delete_backward_char(draft: &Draft) -> Draft {
    if selection_range(draft).is_some() {
        return delete_selected_text(draft);
    }
    if draft.cursor == 0 {
        return draft.clone();
    }
    let start = previous_offset(&draft.value, draft.cursor);
    let value = splice16(&draft.value, start, draft.cursor, "");
    Draft { value, cursor: start, selection_anchor: None }
}

/// Delete: deletes a live selection, else the grapheme after the caret.
pub fn delete_forward_char(draft: &Draft) -> Draft {
    if selection_range(draft).is_some() {
        return delete_selected_text(draft);
    }
    if draft.cursor >= len16(&draft.value) {
        return draft.clone();
    }
    let end = next_offset(&draft.value, draft.cursor);
    let value = splice16(&draft.value, draft.cursor, end, "");
    Draft { value, cursor: draft.cursor, selection_anchor: None }
}

/// Shift, Alt and Ctrl are the newline chords of a modified Enter (xterm modifier parameter = 1 + bitmask, shift = 1,
/// alt = 2, ctrl = 4).
const MODIFIED_ENTER_NEWLINE: i32 = 1 | 2 | 4;

/// The CSI parameter body of an Enter sequence, with or without its ESC prefix; empty for anything else.
pub fn csi_body(text: &str) -> &str {
    if let Some(body) = text.strip_prefix("\x1b[") {
        return body;
    }
    text.strip_prefix('[').unwrap_or("")
}

/// `ToInt32` of a number, as JavaScript's `&` applies it.
fn to_int32(number: f64) -> i32 {
    if !number.is_finite() {
        return 0;
    }
    let wrapped = number.trunc().rem_euclid(4_294_967_296.0);
    (wrapped as u32) as i32
}

/// The modifier bitmask (xterm parameter - 1) of an Enter sequence: kitty `ESC [ 13 ; mod u` or modifyOtherKeys
/// `ESC [ 27 ; mod ; 13 ~`; none for anything else.
fn enter_modifier_bits(input: &str) -> Option<i32> {
    static KITTY: OnceLock<JsRegex> = OnceLock::new();
    static MODIFY_OTHER_KEYS: OnceLock<JsRegex> = OnceLock::new();
    let body = csi_body(input);
    if body.is_empty() {
        return None;
    }
    let kitty = KITTY.get_or_init(|| JsRegex::new_static(r"^13;(\d+)(?::\d+)?(?:;[\d:]+)?u$", ""));
    let modify_other_keys = MODIFY_OTHER_KEYS.get_or_init(|| JsRegex::new_static(r"^27;(\d+);13~$", ""));
    let caps = kitty.captures(body).or_else(|| modify_other_keys.captures(body))?;
    let number = mixdog_js::string_to_number(caps.get(1)?);
    Some(to_int32(number - 1.0))
}

/// Whether `input` is a Shift, Alt or Ctrl + Enter sequence.
pub fn is_modified_enter_sequence(input: &str) -> bool {
    enter_modifier_bits(input).is_some_and(|bits| bits & MODIFIED_ENTER_NEWLINE != 0)
}

/// Whether `input` is any modified Enter. Used to consume the uncommon modifier combinations so raw CSI bytes never reach
/// the draft; a plain Enter (parameter 1, bitmask 0) stays a submit.
pub fn is_any_modified_enter_sequence(input: &str) -> bool {
    enter_modifier_bits(input).is_some_and(|bits| bits != 0)
}
