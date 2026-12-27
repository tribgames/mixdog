/// Bytes of a declaration node scanned for its head. A head longer than this
/// is cut here; `SIG_MAX_CHARS` cuts it again after whitespace collapsing.
const HEAD_SCAN_BYTES: usize = 1024;
/// `sig` length cap in CHARACTERS, before the `…` marker.
const SIG_MAX_CHARS: usize = 160;

pub(super) fn declaration_head(text: &str, start: usize, end: usize, name: &str) -> String {
    if start >= text.len() {
        return String::new();
    }
    let window = head_window(text, start, end, HEAD_SCAN_BYTES);
    let name_end = word_index(window, name).map(|at| at + name.len());
    let bytes = window.as_bytes();
    let mut depth: i32 = 0;
    // Type argument lists nest like brackets but `<` is also a comparison, so
    // only a `<` DIRECTLY after a name opens one (`Vec<T>`, `gen<T = u8>`);
    // `class Foo < Bar` and `a < b` never do. `=>` / `->` do not close one.
    let mut angle: i32 = 0;
    let mut cut = window.len();
    let mut index = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth -= 1,
            b'<' if index > 0 && is_word_byte(bytes[index - 1]) => angle += 1,
            b'>' if angle > 0 && !matches!(bytes[index - 1], b'=' | b'-') => angle -= 1,
            b'{' if depth <= 0 => {
                cut = index;
                break;
            }
            b'{' => depth += 1,
            b'}' => depth -= 1,
            b';' if depth <= 0 => {
                cut = index;
                break;
            }
            b'=' if depth <= 0 && angle <= 0 && !is_comparison(bytes, index) && name_end.is_none_or(|at| index >= at) => {
                cut = initializer_head_end(window, index).unwrap_or(index);
                break;
            }
            b':' if depth <= 0 && rest_of_line_is_empty(bytes, index + 1) => {
                cut = index;
                break;
            }
            b'\n' if depth <= 0 && name_end.is_some_and(|at| index >= at) => {
                cut = index;
                break;
            }
            _ => {}
        }
        index += 1;
    }
    collapse_head(&window[..cut])
}

fn initializer_head_end(window: &str, eq: usize) -> Option<usize> {
    let bytes = window.as_bytes();
    let mut index = skip_spaces(bytes, eq + 1);
    if starts_word_at(window, index, "async") {
        index = skip_spaces(bytes, index + "async".len());
    }
    let function_expression = starts_word_at(window, index, "function");
    let mut depth: i32 = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth -= 1,
            // The arrow itself ends the head, parameters and all.
            b'=' if depth <= 0 && bytes.get(index + 1) == Some(&b'>') => {
                return Some(index + 2);
            }
            // A body opens: a function expression's head is everything before
            // it, any other `{` at this depth is an object/class value.
            b'{' if depth <= 0 => return function_expression.then_some(index),
            b'{' => depth += 1,
            b'}' => depth -= 1,
            // The initializer ended without a parameter list in it.
            b';' | b',' | b'\n' if depth <= 0 => return None,
            _ => {}
        }
        index += 1;
    }
    None
}

pub(super) fn skip_spaces(bytes: &[u8], from: usize) -> usize {
    let mut index = from;
    while index < bytes.len() && bytes[index].is_ascii_whitespace() {
        index += 1;
    }
    index
}

/// `text[at..]` starts with `word` as a whole word.
pub(super) fn starts_word_at(text: &str, at: usize, word: &str) -> bool {
    text.get(at..).is_some_and(|rest| rest.starts_with(word) && !rest.as_bytes().get(word.len()).copied().is_some_and(is_word_byte))
}

/// The `=` at `index` belongs to a comparison operator, not to an assignment.
fn is_comparison(bytes: &[u8], index: usize) -> bool {
    let previous = index.checked_sub(1).map(|at| bytes[at]).is_some_and(|byte| matches!(byte, b'=' | b'!' | b'<' | b'>'));
    previous || bytes.get(index + 1) == Some(&b'=')
}

/// Nothing but spaces (or a trailing comment) between `from` and the line end.
fn rest_of_line_is_empty(bytes: &[u8], from: usize) -> bool {
    let mut index = from;
    while index < bytes.len() && matches!(bytes[index], b' ' | b'\t' | b'\r') {
        index += 1;
    }
    index >= bytes.len() || matches!(bytes[index], b'\n' | b'#')
}

/// `text` trimmed, with every internal whitespace run (newlines included)
/// collapsed to one space. Shared by the `sig` head and the call `recv`.
pub(crate) fn collapse_whitespace(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pending_space = false;
    for ch in text.trim().chars() {
        if ch.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(ch);
    }
    out
}

/// Whitespace-collapsed head, cut at a CHARACTER boundary: `SIG_MAX_CHARS`
/// characters plus `…`, never a byte slice through a multi-byte character.
fn collapse_head(head: &str) -> String {
    let out = collapse_whitespace(head);
    if out.chars().count() <= SIG_MAX_CHARS {
        return out;
    }
    let mut cut: String = out.chars().take(SIG_MAX_CHARS).collect();
    cut.push('…');
    cut
}

pub(super) fn name_line(text: &str, start: usize, end: usize, start_line: u32, name: &str) -> u32 {
    const HEAD_BYTES: usize = 2048;
    if name.is_empty() || start >= text.len() {
        return start_line;
    }
    let head = head_window(text, start, end, HEAD_BYTES);
    match word_index(head, name) {
        Some(index) => start_line + head[..index].matches('\n').count() as u32,
        None => start_line,
    }
}

/// The first `cap` bytes of the declaration at `start..end`, shortened to the
/// nearest character boundary. `start` must be below `text.len()`.
fn head_window(text: &str, start: usize, end: usize, cap: usize) -> &str {
    let mut limit = end.min(text.len()).min(start + cap);
    while limit > start && !text.is_char_boundary(limit) {
        limit -= 1;
    }
    &text[start..limit]
}

/// Byte index of `needle` in `haystack` as a whole word, or `None`.
fn word_index(haystack: &str, needle: &str) -> Option<usize> {
    if needle.is_empty() {
        return None;
    }
    let bytes = haystack.as_bytes();
    haystack.match_indices(needle).find_map(|(index, _)| {
        let before_ok = index == 0 || !is_word_byte(bytes[index - 1]);
        let after = index + needle.len();
        let after_ok = after >= bytes.len() || !is_word_byte(bytes[after]);
        (before_ok && after_ok).then_some(index)
    })
}

pub(super) fn is_word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte >= 0x80
}

/// A modifier keyword stands in the declaration head as its own word.
pub(super) fn has_modifier(head: &str, word: &str) -> bool {
    word_index(head, word).is_some()
}

pub(super) fn has_any_modifier(head: &str, words: &[&str]) -> bool {
    words.iter().any(|word| has_modifier(head, word))
}
