//! Splitting a string into text and escape sequences: the tokenizer of the Ink fork (`node_modules/ink/build/
//! ansi-tokenizer.js`, with `sanitize-ansi.js` on top in `wrap`) and `@alcalzone/ansi-tokenize` 0.3.0, which Ink's
//! output buffer uses to clip and to diff styles.
//!
//! Widths: the characters of [`StyledToken::Char`] are classified the way `@alcalzone/ansi-tokenize` does it
//! (`is-fullwidth-code-point`, a variation selector 16, a regional indicator): 2 or 1 cell. The Ink tokenizer
//! measures nothing.
//!
//! Strings are walked as chars; the JavaScript code walks UTF-16 units. The two differ only in how far an index
//! moves over a character outside the BMP, which no decision in either tokenizer depends on.

use std::cmp::Ordering;
use std::fmt::Display;


use crate::width_tables::WIDE;

pub(crate) const ESC: char = '\u{1b}';
pub(crate) const BEL: char = '\u{7}';
pub(crate) const C1_CSI: char = '\u{9b}';
pub(crate) const C1_ST: char = '\u{9c}';
pub(crate) const C1_OSC: char = '\u{9d}';
pub(crate) const C1_DCS: char = '\u{90}';
pub(crate) const C1_PM: char = '\u{9e}';
pub(crate) const C1_APC: char = '\u{9f}';
pub(crate) const C1_SOS: char = '\u{98}';

/// The SGR sequence of a code: `ansiStyles.color.ansi(code)`.
pub(crate) fn sgr_code(code: impl Display) -> String {
    format!("\u{1b}[{code}m")
}

/// `ansiStyles.codes.get(code)` of ansi-styles 6.2.3: the code that closes an opening SGR code.
pub(crate) fn style_close(code: i64) -> Option<i64> {
    match code {
        0 => Some(0),
        1 | 2 => Some(22),
        3 => Some(23),
        4 => Some(24),
        53 => Some(55),
        7 => Some(27),
        8 => Some(28),
        9 => Some(29),
        30..=37 | 90..=97 => Some(39),
        40..=47 | 100..=107 => Some(49),
        _ => None,
    }
}

/// Whether `code` is the closing code of some style (the values of `ansiStyles.codes`).
pub(crate) fn is_close_code(code: i64) -> bool {
    matches!(code, 0 | 22 | 23 | 24 | 55 | 27 | 28 | 29 | 39 | 49)
}

/// `String.prototype.trim`'s white space: the WhiteSpace and LineTerminator productions of ECMAScript.
pub(crate) fn is_js_whitespace(ch: char) -> bool {
    matches!(
        ch,
        '\t' | '\u{b}' | '\u{c}' | ' ' | '\u{a0}' | '\u{feff}' | '\n' | '\r' | '\u{2028}' | '\u{2029}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}' | '\u{202f}' | '\u{205f}' | '\u{3000}'
    )
}

/// `text.trimStart()`.
pub(crate) fn js_trim_start(text: &str) -> &str {
    text.trim_start_matches(is_js_whitespace)
}

/// `text.trimEnd()`.
pub(crate) fn js_trim_end(text: &str) -> &str {
    text.trim_end_matches(is_js_whitespace)
}

/// `Number.parseInt(text, 10)`: the leading integer, or `None` for NaN. Values past `i64` saturate.
pub(crate) fn js_parse_int(text: &str) -> Option<i64> {
    let text = js_trim_start(text);
    let (negative, digits) = match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    let count = digits.bytes().take_while(u8::is_ascii_digit).count();
    if count == 0 {
        return None;
    }
    let value = digits[..count].parse::<i64>().unwrap_or(i64::MAX);
    Some(if negative { -value } else { value })
}

/// `isFullwidthCodePoint(cp)` of is-fullwidth-code-point 5.1.0: Fullwidth or Wide in the East Asian Width tables.
pub(crate) fn is_fullwidth_code_point(ch: char) -> bool {
    let cp = u32::from(ch);
    WIDE.binary_search_by(|&(lo, hi)| {
        if hi < cp {
            Ordering::Less
        } else if lo > cp {
            Ordering::Greater
        } else {
            Ordering::Equal
        }
    })
    .is_ok()
}

// ---------------------------------------------------------------------------------------------------------------
// The tokenizer of the Ink fork.
// ---------------------------------------------------------------------------------------------------------------

/// A piece of a string: visible text, or one escape sequence (SGR, cursor, OSC 8 hyperlink).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnsiToken {
    Text(String),
    Escape(String),
}

/// The kind of a token of the Ink tokenizer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InkTokenKind {
    Text,
    /// `ESC [` or U+009B, parameters, intermediates, a final byte.
    Csi,
    /// `ESC`, intermediates, a final byte (or a lone ESC, which the Node tokenizer drops).
    Esc,
    Osc,
    Dcs,
    Pm,
    Apc,
    Sos,
    /// A lone U+009C.
    St,
    /// Any other C1 control.
    C1,
    /// A sequence without its end: the rest of the text, which callers drop as one unsafe unit.
    Invalid,
}

/// One token of [`tokenize_ink`]. The fields after `value` are set for `Csi` tokens only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InkToken {
    pub kind: InkTokenKind,
    pub value: String,
    pub parameters: String,
    pub intermediates: String,
    pub final_char: Option<char>,
}

impl InkToken {
    fn plain(kind: InkTokenKind, value: String) -> Self {
        Self { kind, value, parameters: String::new(), intermediates: String::new(), final_char: None }
    }

    fn csi(value: String, csi: CsiSequence) -> Self {
        Self { kind: InkTokenKind::Csi, value, parameters: csi.parameters, intermediates: csi.intermediates, final_char: Some(csi.final_char) }
    }
}

pub(crate) fn is_csi_parameter(ch: char) -> bool {
    ('\u{30}'..='\u{3f}').contains(&ch)
}

pub(crate) fn is_intermediate(ch: char) -> bool {
    ('\u{20}'..='\u{2f}').contains(&ch)
}

pub(crate) fn is_csi_final(ch: char) -> bool {
    ('\u{40}'..='\u{7e}').contains(&ch)
}

fn is_escape_final(ch: char) -> bool {
    ('\u{30}'..='\u{7e}').contains(&ch)
}

fn is_c1_control(ch: char) -> bool {
    ('\u{80}'..='\u{9f}').contains(&ch)
}

/// `hasAnsiControlCharacters(text)`: an ESC or a C1 control is present.
pub fn has_ansi_control_characters(text: &str) -> bool {
    text.chars().any(|ch| ch == ESC || is_c1_control(ch))
}

struct CsiSequence {
    end: usize,
    parameters: String,
    intermediates: String,
    final_char: char,
}

fn collect(chars: &[char], from: usize, to: usize) -> String {
    chars[from..to].iter().collect()
}

fn read_csi(chars: &[char], from: usize) -> Option<CsiSequence> {
    let mut at = from;
    while chars.get(at).is_some_and(|&c| is_csi_parameter(c)) {
        at += 1;
    }
    let parameters = collect(chars, from, at);
    let intermediates_from = at;
    while chars.get(at).is_some_and(|&c| is_intermediate(c)) {
        at += 1;
    }
    let intermediates = collect(chars, intermediates_from, at);
    let final_char = *chars.get(at).filter(|&&c| is_csi_final(c))?;
    Some(CsiSequence { end: at + 1, parameters, intermediates, final_char })
}

/// The end of the control string whose payload starts at `from`: after BEL (when allowed), U+009C or `ESC \`.
/// `ESC ESC` is an escaped ESC of the payload (tmux).
fn find_terminator(chars: &[char], from: usize, allow_bell: bool) -> Option<usize> {
    let mut at = from;
    while at < chars.len() {
        let ch = chars[at];
        if (allow_bell && ch == BEL) || ch == C1_ST {
            return Some(at + 1);
        }
        if ch == ESC {
            match chars.get(at + 1) {
                Some(&ESC) => {
                    at += 2;
                    continue;
                }
                Some(&'\\') => return Some(at + 2),
                _ => {}
            }
        }
        at += 1;
    }
    None
}

/// `ESC`, intermediates, a final character: the end of the sequence.
fn read_escape(chars: &[char], from: usize) -> Option<usize> {
    let mut at = from;
    while chars.get(at).is_some_and(|&c| is_intermediate(c)) {
        at += 1;
    }
    chars.get(at).filter(|&&c| is_escape_final(c)).map(|_| at + 1)
}

fn control_string_of_escape(ch: char) -> Option<(InkTokenKind, bool)> {
    match ch {
        ']' => Some((InkTokenKind::Osc, true)),
        'P' => Some((InkTokenKind::Dcs, false)),
        '^' => Some((InkTokenKind::Pm, false)),
        '_' => Some((InkTokenKind::Apc, false)),
        'X' => Some((InkTokenKind::Sos, false)),
        _ => None,
    }
}

fn control_string_of_c1(ch: char) -> Option<(InkTokenKind, bool)> {
    match ch {
        C1_OSC => Some((InkTokenKind::Osc, true)),
        C1_DCS => Some((InkTokenKind::Dcs, false)),
        C1_PM => Some((InkTokenKind::Pm, false)),
        C1_APC => Some((InkTokenKind::Apc, false)),
        C1_SOS => Some((InkTokenKind::Sos, false)),
        _ => None,
    }
}

fn push_text(tokens: &mut Vec<InkToken>, chars: &[char], from: usize, upto: usize) {
    if upto > from {
        tokens.push(InkToken::plain(InkTokenKind::Text, collect(chars, from, upto)));
    }
}

/// The text before a sequence that never ends, then the rest of the input as one `Invalid` token.
fn push_invalid_rest(tokens: &mut Vec<InkToken>, chars: &[char], text_start: usize, at: usize) {
    push_text(tokens, chars, text_start, at);
    tokens.push(InkToken::plain(InkTokenKind::Invalid, collect(chars, at, chars.len())));
}

/// `tokenizeAnsi(text)` of the Ink fork. A text without ESC or C1 controls is one `Text` token. An incomplete
/// sequence ends the walk: the text before it, then the rest as one `Invalid` token. A lone ESC (not followed by
/// an escape sequence) is an `Esc` token holding just the ESC; the Node tokenizer drops it, and every consumer
/// drops an `Esc` token, so nothing changes but that the tokens now join back to the input.
pub fn tokenize_ink(text: &str) -> Vec<InkToken> {
    if !has_ansi_control_characters(text) {
        return vec![InkToken::plain(InkTokenKind::Text, text.to_owned())];
    }
    let chars: Vec<char> = text.chars().collect();
    let mut tokens = Vec::new();
    let mut text_start = 0;
    let mut at = 0;
    while at < chars.len() {
        let ch = chars[at];
        if ch == ESC {
            let Some(&following) = chars.get(at + 1) else {
                push_invalid_rest(&mut tokens, &chars, text_start, at);
                return tokens;
            };
            if following == '[' {
                let Some(csi) = read_csi(&chars, at + 2) else {
                    push_invalid_rest(&mut tokens, &chars, text_start, at);
                    return tokens;
                };
                push_text(&mut tokens, &chars, text_start, at);
                let end = csi.end;
                tokens.push(InkToken::csi(collect(&chars, at, end), csi));
                at = end;
                text_start = at;
                continue;
            }
            if let Some((kind, bell)) = control_string_of_escape(following) {
                let Some(end) = find_terminator(&chars, at + 2, bell) else {
                    push_invalid_rest(&mut tokens, &chars, text_start, at);
                    return tokens;
                };
                push_text(&mut tokens, &chars, text_start, at);
                tokens.push(InkToken::plain(kind, collect(&chars, at, end)));
                at = end;
                text_start = at;
                continue;
            }
            match read_escape(&chars, at + 1) {
                None => {
                    if is_intermediate(following) {
                        push_invalid_rest(&mut tokens, &chars, text_start, at);
                        return tokens;
                    }
                    push_text(&mut tokens, &chars, text_start, at);
                    tokens.push(InkToken::plain(InkTokenKind::Esc, ESC.to_string()));
                    at += 1;
                    text_start = at;
                }
                Some(end) => {
                    push_text(&mut tokens, &chars, text_start, at);
                    tokens.push(InkToken::plain(InkTokenKind::Esc, collect(&chars, at, end)));
                    at = end;
                    text_start = at;
                }
            }
            continue;
        }
        if ch == C1_CSI {
            let Some(csi) = read_csi(&chars, at + 1) else {
                push_invalid_rest(&mut tokens, &chars, text_start, at);
                return tokens;
            };
            push_text(&mut tokens, &chars, text_start, at);
            let end = csi.end;
            tokens.push(InkToken::csi(collect(&chars, at, end), csi));
            at = end;
            text_start = at;
            continue;
        }
        if let Some((kind, bell)) = control_string_of_c1(ch) {
            let Some(end) = find_terminator(&chars, at + 1, bell) else {
                push_invalid_rest(&mut tokens, &chars, text_start, at);
                return tokens;
            };
            push_text(&mut tokens, &chars, text_start, at);
            tokens.push(InkToken::plain(kind, collect(&chars, at, end)));
            at = end;
            text_start = at;
            continue;
        }
        if is_c1_control(ch) {
            push_text(&mut tokens, &chars, text_start, at);
            let kind = if ch == C1_ST { InkTokenKind::St } else { InkTokenKind::C1 };
            tokens.push(InkToken::plain(kind, ch.to_string()));
            at += 1;
            text_start = at;
            continue;
        }
        at += 1;
    }
    push_text(&mut tokens, &chars, text_start, chars.len());
    tokens
}

/// The tokens of `text`, in order; joined again they give `text`. Visible text is `Text`; every escape sequence,
/// and an unterminated one with everything after it, is `Escape`.
pub fn tokenize(text: &str) -> Vec<AnsiToken> {
    tokenize_ink(text)
        .into_iter()
        .map(|token| match token.kind {
            InkTokenKind::Text => AnsiToken::Text(token.value),
            _ => AnsiToken::Escape(token.value),
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------------------------
// @alcalzone/ansi-tokenize 0.3.0.
// ---------------------------------------------------------------------------------------------------------------
