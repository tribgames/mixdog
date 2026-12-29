//! The edit engine behind `edit`: dialect normalization, the line-ending plan, and the two ways of
//! applying a plan. Everything here is pure text in, text or model-facing error out.

use std::borrow::Cow;
use std::cmp::Reverse;
use std::sync::OnceLock;

use mixdog_core_api::domain::tool::EditOccurrence;
use mixdog_core_api::domain::tool::ToolError;
use mixdog_core_api::domain::tool::ToolErrorCode;
use mixdog_js::js_trim;
use mixdog_js::js_words;
use mixdog_js::utf16_len;
use unicode_normalization::char::decompose_canonical;

use super::common::fail;
use super::hints::nearest_line;

pub(super) fn same_strings_error(shown: Option<&str>, content: &str, old: &str) -> ToolError {
    let Plan { old: target, positions, .. } = plan_eol(content, old, old);
    let place = shown.map(|s| format!(" in {s}")).unwrap_or_default();
    let detail = match positions.len() {
        0 => format!("old_string is not present{place}"),
        1 => {
            let line = content[..positions[0]].matches('\n').count() + 1;
            format!("text is already present{place} at line {line}")
        }
        n => format!("text is already present {n} times{place}{}", match_line_hint(content, &target)),
    };
    super::common::invalid("new_string", "same_as_old", format!("Error: old_string and new_string are identical — no change made ({detail})"))
}

fn conflict(matches: u32, text: String) -> ToolError {
    fail(ToolErrorCode::Conflict { matches }, text)
}

/// `edit failed (<message>)` with the excerpt of `content` around where `old` was looked for.
fn edit_failed(matches: u32, message: &str, content: &str, old: &str) -> ToolError {
    conflict(matches, format!("Error: edit failed ({message}){}", failure_excerpt(content, old, message)))
}

/// Trailing spaces and tabs of lines that end with a line break inside `text`; the final
/// unterminated segment is kept verbatim because the replacement may end mid-line.
fn strip_trailing_blanks(text: &str) -> String {
    let last = text.split('\n').count() - 1;
    text.split('\n')
        .enumerate()
        .map(|(i, seg)| {
            if i == last {
                return seg.to_owned();
            }
            match seg.strip_suffix('\r') {
                Some(body) => format!("{}\r", body.trim_end_matches([' ', '\t'])),
                None => seg.trim_end_matches([' ', '\t']).to_owned(),
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Dashes, curly quotes and unusual spaces folded to ASCII.
fn fold_typographic(c: char) -> char {
    match c {
        '\u{2010}'..='\u{2015}' | '\u{2212}' => '-',
        '\u{00A0}' | '\u{2002}'..='\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{3000}' => ' ',
        other => fold_curly(other),
    }
}

fn opens_quote(prev: Option<char>) -> bool {
    matches!(prev, None | Some(' ' | '\t' | '\n' | '\r' | '(' | '[' | '{' | '\u{2014}' | '\u{2013}'))
}

fn is_letter(c: char) -> bool {
    static LETTER: OnceLock<regex::Regex> = OnceLock::new();
    let re = LETTER.get_or_init(|| regex::Regex::new(r"^\p{L}$").expect("static pattern"));
    re.is_match(c.encode_utf8(&mut [0; 4]))
}

/// Plain quotes of `chars[range]` take the matched span's curly style: open or close by position,
/// an apostrophe between two letters closes.
fn apply_file_quote_style_range(span: &str, chars: &[char], range: std::ops::Range<usize>) -> String {
    let has_double = span.contains(['\u{201C}', '\u{201D}']);
    let has_single = span.contains(['\u{2018}', '\u{2019}']);
    if !has_double && !has_single {
        return chars[range].iter().collect();
    }
    let mut out = String::with_capacity(range.len());
    for i in range {
        let c = chars[i];
        let prev = i.checked_sub(1).map(|p| chars[p]);
        if c == '"' && has_double {
            out.push(if opens_quote(prev) { '\u{201C}' } else { '\u{201D}' });
        } else if c == '\'' && has_single {
            let prev_letter = prev.is_some_and(is_letter);
            let next_letter = chars.get(i + 1).copied().is_some_and(is_letter);
            out.push(if prev_letter && next_letter {
                '\u{2019}'
            } else if opens_quote(prev) {
                '\u{2018}'
            } else {
                '\u{2019}'
            });
        } else {
            out.push(c);
        }
    }
    out
}

/// Preserves the file's original typographic characters across the unchanged prefix and suffix of
/// `old` -> `new`, and applies the span's curly-quote style to the changed middle.
fn restore_typographic(span: &str, old: &str, new: &str) -> String {
    let span_chars: Vec<char> = span.chars().collect();
    let old_chars: Vec<char> = old.chars().collect();
    let new_chars: Vec<char> = new.chars().collect();
    if span_chars.len() != old_chars.len() {
        return apply_file_quote_style_range(span, &new_chars, 0..new_chars.len());
    }
    let prefix = old_chars.iter().zip(&new_chars).take_while(|(a, b)| a == b).count();
    let max_suffix = old_chars.len().min(new_chars.len()) - prefix;
    let suffix = old_chars.iter().rev().zip(new_chars.iter().rev()).take(max_suffix).take_while(|(a, b)| a == b).count();
    let mid_end = new_chars.len() - suffix;

    let mut out = String::with_capacity(new.len().max(span.len()));
    out.extend(&span_chars[..prefix]);
    if prefix < mid_end {
        out.push_str(&apply_file_quote_style_range(span, &new_chars, prefix..mid_end));
    }
    out.extend(&span_chars[old_chars.len() - suffix..]);
    out
}

/// `old` missed byte-exact but matches after the 1:1 fold: the file's own span, with the
/// replacement keeping the file's typography in unchanged prefix/suffix and quote style in the
/// changed middle. Refuses ambiguous multi-matches when `replace_all` is off; with `replace_all`
/// every span must be identical, so no occurrence is silently skipped.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
fn typographic_rematch(content: &str, old: &str, new: &str, replace_all: bool) -> Result<Option<(String, String)>, ToolError> {
    let want = read_as(old, Tier::Typographic);
    let mut first: Option<&str> = None;
    let mut all_same = true;
    let mut count = 0usize;
    let mut lines: Vec<usize> = Vec::new();
    let (mut line, mut counted) = (1usize, 0usize);
    for (start, end) in occurrences(content, &want, Tier::Typographic, old != "\r") {
        let slice = &content[start..end];
        match first {
            None => first = Some(slice),
            Some(f) if slice != f => all_same = false,
            _ => {}
        }
        count += 1;
        if lines.len() < 8 {
            line += content[counted..start].matches('\n').count();
            counted = start;
            lines.push(line);
        }
    }
    let Some(span) = first else {
        return Ok(None);
    };
    if span == old && all_same {
        return Ok(None);
    }
    if count > 1 && !replace_all {
        let hint = format_line_hint(&lines, count);
        let message = format!(
            "old_string found {count} times{hint} (matched after typographic normalization); add surrounding lines to make it unique, or set replace_all to true to change every occurrence"
        );
        return Err(edit_failed(count as u32, &message, content, span));
    }
    if span == old || (replace_all && !all_same) {
        return Ok(None);
    }
    let styled = restore_typographic(span, old, new);
    Ok(Some((span.to_owned(), styled)))
}

/// The replacement, `old_string`, and whether typographic normalization matched.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
pub(super) fn dialect(
    content: &str,
    preserve_trailing_blanks: bool,
    mut old: String,
    mut new: String,
    replace_all: bool,
) -> Result<(String, String, bool), ToolError> {
    if !preserve_trailing_blanks {
        new = strip_trailing_blanks(&new);
    }
    let mut typographic = false;
    if !content.contains(&old)
        && let Some((span, styled)) = typographic_rematch(content, &old, &new, replace_all)?
    {
        old = span;
        new = styled;
        typographic = true;
    }
    Ok((old, new, typographic))
}

/// `n` and the text of a line shown as `<n>\t<text>`.
fn line_number_split(line: &str) -> Option<(u64, &str)> {
    let (digits, text) = line.split_once('\t')?;
    if digits.starts_with('0') || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((digits.parse().ok()?, text))
}

/// Whether a line of an edit or hunk is on the old side only, on both (hunk context), or on the new side only.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Side {
    Old,
    Both,
    New,
}

pub(super) const RESEND_WITHOUT_LINE_NUMBERS: &str =
    "a new line starts with a `<n>\\t` line-number prefix but copies no old line; resend the old and new text without line-number prefixes";

/// `lines` read without the `<n>\t` prefixes of a model that copied read/grep gutters, or `None` to read them as written.
/// They are read as written unless every old line carries a prefix with consecutive numbers and `exact` (given the old
/// lines as written) finds no occurrence of them in the file: text the file holds exactly is its own content. Once the old
/// lines are read without prefixes, a new line copying one of them loses its prefix too; any other new line carrying a
/// prefix is an error, as nothing tells a number shown by the tool from the line's own text.
pub(super) fn unnumbered<'a>(lines: &[(Side, &'a str)], exact: impl FnOnce(&[&str]) -> bool) -> Option<Result<Vec<&'a str>, &'static str>> {
    let old: Vec<&str> = lines.iter().filter(|(side, _)| *side != Side::New).map(|(_, line)| *line).collect();
    let mut next = None;
    for line in &old {
        let (n, _) = line_number_split(line)?;
        if next.is_some_and(|expected| expected != n) {
            return None;
        }
        next = Some(n.checked_add(1)?);
    }
    if old.is_empty() || exact(&old) {
        return None;
    }
    Some(
        lines
            .iter()
            .map(|&(side, line)| match line_number_split(line) {
                Some((_, text)) if side != Side::New || old.contains(&line) => Ok(text),
                Some(_) => Err(RESEND_WITHOUT_LINE_NUMBERS),
                None => Ok(line),
            })
            .collect(),
    )
}

/// What a string edit made of a text.
#[derive(Debug)]
pub(super) struct Replaced {
    pub text: String,
    pub count: usize,
    /// Whether typographic normalization matched.
    pub typographic: bool,
    /// Each byte range of the text before that was replaced, with the bytes written in its place, in order.
    pub splices: Vec<(usize, usize, usize)>,
}

/// One text replacement of a call.
#[derive(Clone, Copy)]
pub(super) struct TextEdit<'a> {
    pub old: &'a str,
    pub new: &'a str,
    pub replace_all: bool,
}

/// `items` made in order, each on the text the ones before it left. `listed`: they are the call's `edits`, so the one that
/// fails is named.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
#[allow(clippy::too_many_arguments, reason = "the edit call's inputs, passed through to replace")]
pub(super) fn replace_each(
    content: &str,
    preserve_trailing_blanks: bool,
    items: &[TextEdit<'_>],
    listed: bool,
    utf8: bool,
    occupation: Option<EditOccurrence>,
    shown: Option<&str>,
    views: bool,
) -> Result<Replaced, ToolError> {
    let mut done: Option<Replaced> = None;
    for (i, &TextEdit { old, new, replace_all }) in items.iter().enumerate() {
        let text = done.as_ref().map_or(content, |done| done.text.as_str());
        let next = if old == new {
            Err(same_strings_error(shown, text, old))
        } else {
            replace(text, preserve_trailing_blanks, old, new, replace_all, utf8, occupation, shown, views)
        };
        let next = next.map_err(|e| if listed { item_error(i, e) } else { e })?;
        done = Some(match done {
            None => next,
            Some(done) => Replaced {
                text: next.text,
                count: done.count + next.count,
                typographic: done.typographic || next.typographic,
                splices: joined_splices(&done.splices, &next.splices),
            },
        });
    }
    Ok(done.unwrap_or_else(|| Replaced { text: content.to_owned(), count: 0, typographic: false, splices: Vec::new() }))
}

/// The failure of item `i` of `edits`, which kept the whole call from being written. Its lines are those of the text the
/// items before it left, not of the file.
fn item_error(i: usize, mut error: ToolError) -> ToolError {
    let text = error.message_for_model.strip_prefix("Error: ").unwrap_or(&error.message_for_model);
    let (head, rest) = text.split_once('\n').map_or((text, String::new()), |(head, rest)| (head, format!("\n{rest}")));
    let (counted, rest) = match rest.strip_prefix("\ncurrent file ") {
        _ if i == 0 => ("", rest),
        Some(tail) => ("; its lines count the edits before it", format!("\nwith the edits before it, file {tail}")),
        None => ("; its lines count the edits before it", rest),
    };
    error.message_for_model = format!("Error: edits[{i}]: {head} — nothing was written{counted}{rest}");
    error
}

/// `first`, then `second` of the text it left, as the splices of the text before both; ones that meet become one.
fn joined_splices(first: &[(usize, usize, usize)], second: &[(usize, usize, usize)]) -> Vec<(usize, usize, usize)> {
    // In the text between: where each starts and ends, how much longer its range was before and is after.
    let mut marks: Vec<(usize, usize, isize, isize)> = Vec::with_capacity(first.len() + second.len());
    let mut shift = 0isize;
    for &(start, end, written) in first {
        let (at, grown) = (start.strict_add_signed(shift), written as isize - (end - start) as isize);
        marks.push((at, at + written, -grown, 0));
        shift += grown;
    }
    marks.extend(second.iter().map(|&(start, end, written)| (start, end, 0, written as isize - (end - start) as isize)));
    marks.sort_unstable();
    let mut met: Vec<(usize, usize, isize, isize)> = Vec::with_capacity(marks.len());
    for mark in marks {
        match met.last_mut() {
            Some(last) if mark.0 <= last.1 => {
                last.1 = last.1.max(mark.1);
                last.2 += mark.2;
                last.3 += mark.3;
            }
            _ => met.push(mark),
        }
    }
    let mut shift = 0isize;
    met.into_iter()
        .map(|(at, to, before, after)| {
            let start = at.strict_add_signed(shift);
            shift += before;
            (start, to.strict_add_signed(shift), (to - at).strict_add_signed(after))
        })
        .collect()
}

/// The edit of `content`. `old` is read without line-number prefixes only as [`unnumbered`] decides, before any
/// tolerant matching.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
#[allow(clippy::too_many_arguments, reason = "the edit call's inputs, passed through to dialect and apply")]
pub(super) fn replace(
    content: &str,
    preserve_trailing_blanks: bool,
    old: &str,
    new: &str,
    replace_all: bool,
    utf8: bool,
    occupation: Option<EditOccurrence>,
    shown: Option<&str>,
    views: bool,
) -> Result<Replaced, ToolError> {
    let attempt = |old: &str, new: &str| -> Result<Replaced, ToolError> {
        // A same-anchor batch member skips dialect normalization: its occurrence count is bound to the original
        // old_string (`adaptStrReplace`).
        let (old, new, dialect_typographic) = match occupation {
            Some(_) => (old.to_owned(), new.to_owned(), false),
            None => dialect(content, preserve_trailing_blanks, old.to_owned(), new.to_owned(), replace_all)?,
        };
        if old == new {
            return Err(same_strings_error(shown, content, &old));
        }
        let mut replaced = apply(content, &old, &new, replace_all, utf8, occupation, shown)?;
        replaced.typographic |= dialect_typographic;
        Ok(replaced)
    };
    let exact = |old: &str, new: &str| !plan_eol(content, old, new).positions.is_empty();
    // While views are shown, a `[path#TAG]` line above numbered rows names the view they came from: it goes with their
    // prefixes, or stays text.
    fn headless(text: &str) -> Option<&str> {
        text.split_once('\n').filter(|(first, _)| super::view::is_view_header(first)).map(|(_, rest)| rest)
    }
    let (rows_old, rows_new) = match headless(old) {
        Some(rest) if views && !exact(old, new) => (rest, headless(new).unwrap_or(new)),
        _ => (old, new),
    };
    let (old_body, new_body) = (rows_old.strip_suffix('\n').unwrap_or(rows_old), rows_new.strip_suffix('\n').unwrap_or(rows_new));
    let lines: Vec<(Side, &str)> = old_body.split('\n').map(|l| (Side::Old, l)).chain(new_body.split('\n').map(|l| (Side::New, l))).collect();
    match unnumbered(&lines, |_| exact(old, new) || exact(rows_old, rows_new)) {
        None => attempt(old, new),
        Some(Err(why)) => Err(super::common::invalid("new_string", "line_numbers", format!("Error: {why}"))),
        Some(Ok(texts)) => {
            let (old_texts, new_texts) = texts.split_at(old_body.split('\n').count());
            attempt(&(old_texts.join("\n") + &rows_old[old_body.len()..]), &(new_texts.join("\n") + &rows_new[new_body.len()..]))
        }
    }
}

/// Extends a deleted span over its immediately following line break when the match covers whole
/// line(s) (starts at line start, does not itself start or end with a break, and sits right before
/// a break).
fn absorb_eol(bytes: &[u8], start: usize, end: usize) -> usize {
    let slice = &bytes[start..end];
    if slice.is_empty() || matches!(slice[0], b'\n' | b'\r') || matches!(slice[slice.len() - 1], b'\n' | b'\r') {
        return end;
    }
    if start > 0 && !matches!(bytes[start - 1], b'\n' | b'\r') {
        return end;
    }
    if bytes.get(end) == Some(&b'\r') && bytes.get(end + 1) == Some(&b'\n') {
        end + 2
    } else if matches!(bytes.get(end), Some(b'\n' | b'\r')) {
        end + 1
    } else {
        end
    }
}

fn has_eol(text: &str) -> bool {
    text.contains(['\r', '\n'])
}

fn convert_eol(text: &str, eol: &str) -> String {
    let lf = text.replace("\r\n", "\n").replace('\r', "\n");
    if eol == "\n" { lf } else { lf.replace('\n', eol) }
}

/// The first line break of `text`, `\r\n` counting as one.
fn first_eol(text: &str) -> Option<&'static str> {
    let at = text.find(['\r', '\n'])?;
    Some(if text[at..].starts_with("\r\n") {
        "\r\n"
    } else if text[at..].starts_with('\n') {
        "\n"
    } else {
        "\r"
    })
}

/// The convention around one match: the style inside the matched span, else the terminator of the
/// line the match sits on. Only the replaced span adopts it.
fn surrounding_eol(content: &str, start: usize, end: usize, matched: &str) -> Option<&'static str> {
    if matched.contains("\r\n") {
        return Some("\r\n");
    }
    if matched.contains('\n') {
        return Some("\n");
    }
    if matched.contains('\r') {
        return Some("\r");
    }
    if let Some(after) = first_eol(&content[end..]) {
        return Some(after);
    }
    let before = &content[..start];
    let nl = before.rfind('\n');
    let cr = before.rfind('\r');
    if nl.is_some_and(|n| n > 0 && before.as_bytes()[n - 1] == b'\r') {
        return Some("\r\n");
    }
    if nl.is_some() || cr.is_some() {
        let (n, c) = (nl.map_or(-1, |n| n as isize), cr.map_or(-1, |c| c as isize));
        return Some(if n > c { "\n" } else { "\r" });
    }
    None
}

/// Whether `content[at..at + len]` cuts a `\r\n` line break in half at either boundary.
fn splits_crlf(content: &str, at: usize, len: usize) -> bool {
    let bytes = content.as_bytes();
    let slice = &bytes[at..at + len];
    (slice.first() == Some(&b'\n') && at > 0 && bytes[at - 1] == b'\r') || (slice.last() == Some(&b'\r') && bytes.get(at + len) == Some(&b'\n'))
}

fn find_occurrences(content: &str, needle: &str) -> Vec<usize> {
    let mut out = Vec::new();
    if needle.is_empty() {
        return out;
    }
    let protect_crlf = needle != "\r";
    let step = needle.chars().next().map_or(1, char::len_utf8);
    let mut from = 0;
    while let Some(rel) = content[from..].find(needle) {
        let at = from + rel;
        if protect_crlf && splits_crlf(content, at, needle.len()) {
            from = at + step;
            continue;
        }
        out.push(at);
        from = at + needle.len();
    }
    out
}

struct Plan {
    old: String,
    rebased: bool,
    positions: Vec<usize>,
    replacements: Vec<String>,
    uniform: bool,
}

/// `old` is rebased onto the file's own line endings for matching only, and every occurrence gets
/// its own replacement speaking that occurrence's local convention.
fn plan_eol(content: &str, old: &str, new: &str) -> Plan {
    let mut match_old = old.to_owned();
    let mut rebased = false;
    let mut positions = find_occurrences(content, &match_old);
    if positions.is_empty() && has_eol(&match_old) {
        for eol in ["\r\n", "\n", "\r"] {
            let candidate = convert_eol(&match_old, eol);
            if candidate != match_old {
                let found = find_occurrences(content, &candidate);
                if !found.is_empty() {
                    match_old = candidate;
                    positions = found;
                    rebased = true;
                    break;
                }
            }
        }
    }
    let replacements: Vec<String> = positions
        .iter()
        .map(|&at| {
            if !has_eol(new) {
                return new.to_owned();
            }
            match surrounding_eol(content, at, at + match_old.len(), &match_old) {
                Some(eol) => convert_eol(new, eol),
                None => new.to_owned(),
            }
        })
        .collect();
    let uniform = replacements.iter().all(|r| r == new);
    Plan { old: match_old, rebased, positions, replacements, uniform }
}

/// The edit of `content`, or the model-facing failure. `utf8` is false for a UTF-16 file, which only the exact applier
/// splices.
/// `occupation` is a same-anchor batch member's `editOccurrence`: when `skip + expected`
/// occurrences remain, the occurrence after `skip` earlier-written matches is consumed; any other
/// count falls through to strict ambiguity/not-found handling.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
pub(super) fn apply(
    content: &str,
    old: &str,
    new: &str,
    replace_all: bool,
    utf8: bool,
    occupation: Option<EditOccurrence>,
    shown: Option<&str>,
) -> Result<Replaced, ToolError> {
    let plan = plan_eol(content, old, new);
    if !plan.positions.is_empty() && plan.replacements.iter().all(|r| *r == plan.old) {
        return Err(same_strings_error(shown, content, &plan.old));
    }
    if let Some(occ) = occupation
        && !replace_all
    {
        let needed = (occ.skip as usize).saturating_add(occ.expected as usize);
        if occ.expected >= 1 && needed >= 2 && plan.positions.len() == needed {
            let idx = occ.skip as usize;
            let at = plan.positions[idx];
            let text = format!("{}{}{}", &content[..at], plan.replacements[idx], &content[at + plan.old.len()..]);
            return Ok(Replaced { text, count: 1, typographic: false, splices: vec![(at, at + plan.old.len(), plan.replacements[idx].len())] });
        }
        if occ.skip > 0 && plan.positions.len() <= occ.skip as usize {
            return Err(edit_failed(0, "old_string not found", content, &plan.old));
        }
    }
    let absorb = occupation.is_none();
    if !utf8 || plan.rebased || !plan.uniform {
        return apply_exact(content, &plan, replace_all, absorb);
    }
    apply_tiered(content, &plan.old, new, replace_all, absorb)
}

#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
fn apply_exact(content: &str, plan: &Plan, replace_all: bool, absorb: bool) -> Result<Replaced, ToolError> {
    let n = plan.positions.len();
    if n == 0 {
        return Err(edit_failed(0, "old_string not found", content, &plan.old));
    }
    if n > 1 && !replace_all {
        let message = format!("old_string found {n} times");
        return Err(conflict(
            n as u32,
            format!(
                "Error: edit failed ({message}{}; pass replace_all:true or extend old_string){}",
                match_line_hint(content, &plan.old),
                failure_excerpt(content, &plan.old, &message)
            ),
        ));
    }
    let bytes = content.as_bytes();
    let count = if replace_all { n } else { 1 };
    let mut out = String::with_capacity(content.len());
    let mut splices = Vec::with_capacity(count);
    let mut cursor = 0;
    for k in 0..count {
        let at = plan.positions[k];
        let mut end = at + plan.old.len();
        if absorb && plan.replacements[k].is_empty() {
            end = absorb_eol(bytes, at, end);
        }
        out.push_str(&content[cursor..at]);
        out.push_str(&plan.replacements[k]);
        splices.push((at, end, plan.replacements[k].len()));
        cursor = end;
    }
    out.push_str(&content[cursor..]);
    Ok(Replaced { text: out, count, typographic: false, splices })
}

enum Miss {
    NotFound(String),
    Many(usize),
}

#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
fn apply_tiered(content: &str, old: &str, new: &str, replace_all: bool, absorb: bool) -> Result<Replaced, ToolError> {
    let (spans, tier) = match locate(content, old, replace_all) {
        Ok(found) => found,
        Err(Miss::NotFound(hint)) => {
            return Err(edit_failed(0, &format!("old_string not found{hint}"), content, old));
        }
        Err(Miss::Many(n)) => {
            let advice = "add surrounding lines to make it unique, or set replace_all to true to change every occurrence";
            let message = format!("old_string found {n} times; {advice}");
            let hinted = format!("old_string found {n} times{}; {advice}", match_line_hint(content, old));
            return Err(conflict(n as u32, format!("Error: edit failed ({hinted}){}", failure_excerpt(content, old, &message))));
        }
    };
    let bytes = content.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut cursor = 0;
    let count = spans.len();
    let mut splices = Vec::with_capacity(count);
    for (start, mut end) in spans {
        if absorb && new.is_empty() {
            end = absorb_eol(bytes, start, end);
        }
        out.extend_from_slice(&bytes[cursor..start]);
        let written = out.len();
        if !new.is_empty() {
            let replacement = match tier {
                Some(tier) => restore_loose(&content[start..end], old, new, tier, bytes),
                None => preserve_eol(new, &bytes[start..end], bytes),
            };
            out.extend_from_slice(&replacement);
        }
        splices.push((start, end, out.len() - written));
        cursor = end;
    }
    out.extend_from_slice(&bytes[cursor..]);
    // Spans fall on character boundaries and the replacement is text.
    Ok(Replaced { text: String::from_utf8(out).expect("spliced text stays valid UTF-8"), count, typographic: tier.is_some(), splices })
}

fn is_view_boundary(v: &View, k: usize) -> bool {
    k == 0 || k == v.chars.len() || v.spans[k - 1].0 != v.spans[k].0
}

fn view_byte_offset(v: &View, k: usize, total_len: usize) -> usize {
    if k == 0 {
        0
    } else if k == v.chars.len() {
        total_len
    } else {
        v.spans[k].0
    }
}

/// Keeps `span`'s original bytes across the unchanged prefix and suffix of `old` -> `new` under a
/// loose `tier`, styling curly quotes and line endings only in the changed middle.
fn restore_loose(span: &str, old: &str, new: &str, tier: Tier, file: &[u8]) -> Vec<u8> {
    let span_v = view(span, tier);
    let old_v = view(old, tier);
    let new_v = view(new, tier);
    if span_v.chars.len() != old_v.chars.len() {
        let styled = if matches!(tier, Tier::Curly) {
            let new_chars: Vec<char> = new.chars().collect();
            apply_file_quote_style_range(span, &new_chars, 0..new_chars.len())
        } else {
            new.to_owned()
        };
        return preserve_eol(&styled, span.as_bytes(), file);
    }

    let old_len = old_v.chars.len();
    let new_len = new_v.chars.len();
    let mut prefix = old_v.chars.iter().zip(&new_v.chars).take_while(|(a, b)| a == b).count();
    while prefix > 0 && !(is_view_boundary(&span_v, prefix) && is_view_boundary(&old_v, prefix) && is_view_boundary(&new_v, prefix)) {
        prefix -= 1;
    }
    let max_suffix = old_len.min(new_len) - prefix;
    let mut suffix = old_v.chars.iter().rev().zip(new_v.chars.iter().rev()).take(max_suffix).take_while(|(a, b)| a == b).count();
    while suffix > 0
        && !(is_view_boundary(&span_v, old_len - suffix) && is_view_boundary(&old_v, old_len - suffix) && is_view_boundary(&new_v, new_len - suffix))
    {
        suffix -= 1;
    }

    let span_prefix_end = view_byte_offset(&span_v, prefix, span.len());
    let span_suffix_start = view_byte_offset(&span_v, old_len - suffix, span.len());
    let new_mid_start = view_byte_offset(&new_v, prefix, new.len());
    let new_mid_end = view_byte_offset(&new_v, new_len - suffix, new.len());

    let mut out = Vec::with_capacity(new.len().max(span.len()));
    out.extend_from_slice(&span.as_bytes()[..span_prefix_end]);
    if new_mid_start < new_mid_end {
        let mid = if matches!(tier, Tier::Curly) {
            let new_chars: Vec<char> = new.chars().collect();
            let char_start = new[..new_mid_start].chars().count();
            let char_end = char_start + new[new_mid_start..new_mid_end].chars().count();
            apply_file_quote_style_range(span, &new_chars, char_start..char_end)
        } else {
            new[new_mid_start..new_mid_end].to_owned()
        };
        out.extend_from_slice(&preserve_eol_part(&mid, span.as_bytes(), file, span_suffix_start == span.len()));
    }
    out.extend_from_slice(&span.as_bytes()[span_suffix_start..]);
    out
}

#[derive(Clone, Copy)]
enum Tier {
    /// [`fold_typographic`], which only [`typographic_rematch`] matches by.
    Typographic,
    Curly,
    Nfc,
    Crlf,
}

fn fold_curly(c: char) -> char {
    match c {
        '\u{2018}'..='\u{201B}' => '\'',
        '\u{201C}'..='\u{201F}' => '"',
        other => other,
    }
}

/// `s` as one entry per normalized char, each paired with the byte span of the source it covers.
struct View {
    chars: Vec<char>,
    spans: Vec<(usize, usize)>,
}

fn view(s: &str, tier: Tier) -> View {
    let mut view = View { chars: Vec::new(), spans: Vec::new() };
    let mut at = 0;
    while let Some(end) = read_char(s, at, tier, |c| view.chars.push(c)) {
        view.spans.resize(view.chars.len(), (at, end));
        at = end;
    }
    view
}

/// The chars `s` reads as under `tier`.
fn read_as(s: &str, tier: Tier) -> Vec<char> {
    let (mut chars, mut at) = (Vec::new(), 0);
    while let Some(end) = read_char(s, at, tier, |c| chars.push(c)) {
        at = end;
    }
    chars
}

/// Hands `each` what the source character at byte `at` reads as under `tier` (a `\r\n` is one character under
/// [`Tier::Crlf`]), and gives the byte it ends at; `None` at the end of `s`.
fn read_char(s: &str, at: usize, tier: Tier, mut each: impl FnMut(char)) -> Option<usize> {
    let c = s[at..].chars().next()?;
    let end = at + c.len_utf8();
    match tier {
        Tier::Typographic => each(fold_typographic(c)),
        Tier::Curly => each(fold_curly(c)),
        Tier::Nfc => decompose_canonical(c, each),
        Tier::Crlf if c == '\r' && s.as_bytes().get(end) == Some(&b'\n') => {
            each('\n');
            return Some(end + 1);
        }
        Tier::Crlf => each(c),
    }
    Some(end)
}

/// The byte ranges of `source` that read as `needle` under `tier`, overlapping ones too: each covers whole source
/// characters and cuts no `\r\n` in half (`protect_crlf`). An empty `needle` stands nowhere. Read in place: a large file is
/// not copied to be searched.
fn occurrences<'a>(source: &'a str, needle: &'a [char], tier: Tier, protect_crlf: bool) -> impl Iterator<Item = (usize, usize)> + 'a {
    let mut next = if needle.is_empty() { source.len() } else { 0 };
    std::iter::from_fn(move || {
        loop {
            let start = next;
            let mut left = needle.iter();
            let mut same = true;
            next = read_char(source, start, tier, |c| same &= left.next() == Some(&c))?;
            let mut end = next;
            while same && !left.as_slice().is_empty() {
                match read_char(source, end, tier, |c| same &= left.next() == Some(&c)) {
                    Some(past) => end = past,
                    None => same = false,
                }
            }
            if same && !(protect_crlf && splits_crlf(source, start, end - start)) {
                return Some((start, end));
            }
        }
    })
}

/// [`occurrences`] of `needle` as it is written.
fn exact_occurrences<'a>(source: &'a str, needle: &'a str, protect_crlf: bool) -> impl Iterator<Item = (usize, usize)> + 'a {
    let step = needle.chars().next().map(char::len_utf8);
    let mut from = 0;
    std::iter::from_fn(move || {
        let step = step?;
        loop {
            let at = from + source[from..].find(needle)?;
            from = at + step;
            if !(protect_crlf && splits_crlf(source, at, needle.len())) {
                return Some((at, at + needle.len()));
            }
        }
    })
}

/// Byte ranges, in order.
type Spans = Vec<(usize, usize)>;

/// The spans to replace, and the tier `old` was found under: `None` as it is written.
fn locate(source: &str, old: &str, replace_all: bool) -> Result<(Spans, Option<Tier>), Miss> {
    let protect_crlf = old != "\r";
    if let Some(spans) = chosen(exact_occurrences(source, old, protect_crlf), replace_all)? {
        return Ok((spans, None));
    }
    for tier in [Tier::Curly, Tier::Nfc, Tier::Crlf] {
        if let Some(spans) = chosen(occurrences(source, &read_as(old, tier), tier, protect_crlf), replace_all)? {
            return Ok((spans, Some(tier)));
        }
    }
    Err(Miss::NotFound(nearest_match_hint(source, old)))
}

/// The one occurrence found, or with `replace_all` each that begins past the one before; `None` when there is none.
fn chosen(mut found: impl Iterator<Item = (usize, usize)>, replace_all: bool) -> Result<Option<Spans>, Miss> {
    let Some(first) = found.next() else { return Ok(None) };
    let mut spans = vec![first];
    if replace_all {
        for (start, end) in found {
            if spans.last().is_none_or(|last| start >= last.1) {
                spans.push((start, end));
            }
        }
    } else {
        // Occurrences counting overlaps: `aa` in `aaa` is two.
        let more = found.count();
        if more > 0 {
            return Err(Miss::Many(more + 1));
        }
    }
    Ok(Some(spans))
}

/// First file line holding the longest token of `old`'s first non-blank line.
fn nearest_match_hint(source: &str, old: &str) -> String {
    let keyword = old.lines().find(|line| !line.trim().is_empty()).and_then(|line| line.split_whitespace().max_by_key(|token| token.len())).unwrap_or("");
    if keyword.chars().count() < 4 {
        return String::new();
    }
    for (index, line) in source.lines().enumerate() {
        if line.contains(keyword) {
            let trimmed = line.trim();
            let content: String = trimmed.chars().take(120).collect();
            let ellipsis = if trimmed.chars().count() > 120 { "…" } else { "" };
            return format!("; nearest match on line {}: {content}{ellipsis}", index + 1);
        }
    }
    String::new()
}

/// The replacement with the line endings of the slice it replaces; a file that mixes endings is
/// never given endings it did not already use.
fn preserve_eol(new: &str, slice: &[u8], file: &[u8]) -> Vec<u8> {
    preserve_eol_part(new, slice, file, true)
}

/// `new` as the whole replacement of `content`, in the line endings `content` used.
pub(super) fn whole_file_eol(content: &str, new: &str) -> String {
    String::from_utf8(preserve_eol(new, content.as_bytes(), content.as_bytes())).expect("line-ending conversion keeps UTF-8")
}

fn preserve_eol_part(new: &str, slice: &[u8], file: &[u8], keep_trailing_cr: bool) -> Vec<u8> {
    let slice_str = String::from_utf8_lossy(slice);
    let has_crlf = slice_str.contains("\r\n");
    let has_lf = slice_str.contains('\n');
    if !has_crlf && !has_lf {
        if file.contains(&b'\r') && !file.contains(&b'\n') {
            return new.replace("\r\n", "\n").replace('\n', "\r").into_bytes();
        }
        if !file.windows(2).any(|w| w == b"\r\n") {
            return new.as_bytes().to_vec();
        }
        for i in 0..file.len() {
            if file[i] == b'\n' && (i == 0 || file[i - 1] != b'\r') {
                return new.as_bytes().to_vec();
            }
        }
        return new.replace("\r\n", "\n").replace('\n', "\r\n").into_bytes();
    }
    let lf = new.replace("\r\n", "\n");
    let mut result = if has_crlf { lf.replace('\n', "\r\n") } else { lf };
    if keep_trailing_cr && slice_str.ends_with('\r') && !result.ends_with('\r') && !result.ends_with('\n') {
        result.push('\r');
    }
    result.into_bytes()
}

fn format_line_hint(lines: &[usize], total: usize) -> String {
    if lines.is_empty() {
        return String::new();
    }
    let mut parts: Vec<String> = lines.iter().take(8).map(usize::to_string).collect();
    if total > parts.len() {
        parts.push("…".to_owned());
    }
    format!(" at lines {}", parts.join(", "))
}

/// ` at lines 1, 3` for the first eight non-overlapping occurrences, `, …` when there are more.
fn match_line_hint(content: &str, old: &str) -> String {
    let positions = find_occurrences(content, old);
    let lines: Vec<usize> = positions.iter().take(8).map(|p| content[..*p].matches('\n').count() + 1).collect();
    format_line_hint(&lines, positions.len())
}

/// The line number after `nearest match on line `, matched without regard to ASCII case.
fn nearest_match_line(text: &str) -> Option<usize> {
    const KEY: &[u8] = b"nearest match on line ";
    let bytes = text.as_bytes();
    let at = (0..bytes.len().saturating_sub(KEY.len() - 1)).find(|&i| bytes[i..i + KEY.len()].eq_ignore_ascii_case(KEY))?;
    let digits: String = text[at + KEY.len()..].chars().take_while(char::is_ascii_digit).collect();
    if digits.is_empty() {
        return None;
    }
    Some(digits.parse::<usize>().unwrap_or(usize::MAX))
}

fn excerpt_center(source: &str, old: &str, error_text: &str) -> Option<usize> {
    if let Some(n) = nearest_match_line(error_text) {
        return Some(n.saturating_sub(1));
    }
    if !old.is_empty()
        && let Some(at) = source.find(old)
    {
        return Some(source[..at].matches('\n').count());
    }
    let mut tokens: Vec<&str> = js_words(old).filter(|t| utf16_len(t) >= 4).collect();
    tokens.sort_by_key(|t| Reverse(utf16_len(t)));
    for token in tokens.into_iter().take(5) {
        if let Some(hit) = source.split('\n').position(|l| l.contains(token)) {
            return Some(hit);
        }
    }
    let wanted = old.split('\n').find(|l| !js_trim(l).is_empty())?;
    nearest_line(source.split('\n'), wanted, 0)
}

fn failure_excerpt(content: &str, old: &str, error_text: &str) -> String {
    let source = if content.contains("\r\n") { Cow::Owned(content.replace("\r\n", "\n")) } else { Cow::Borrowed(content) };
    let Some(center) = excerpt_center(&source, old, error_text) else {
        let lines = source.split('\n').count();
        return format!("\ncurrent file has {lines} line(s) and contains nothing resembling old_string — verify the path and re-read before retrying.");
    };
    let start = center.saturating_sub(3);
    let mut rows: Vec<String> = Vec::new();
    let mut chars = 0;
    for raw in source.split('\n').skip(start).take(10) {
        let shown = if utf16_len(raw) > 240 { format!("{}…", mixdog_js::slice_utf16(raw, 240)) } else { raw.to_owned() };
        chars += utf16_len(&shown) + 1;
        if chars > 3000 {
            rows.push("…".to_owned());
            break;
        }
        rows.push(shown);
    }
    if rows.is_empty() {
        return String::new();
    }
    format!("\ncurrent file excerpt lines {}-{} (use exact current text for retry):\n{}", start + 1, start + rows.len(), rows.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_full(content: &str, preserve_blanks: bool, old: &str, new: &str, replace_all: bool) -> Result<(String, usize, bool), ToolError> {
        replace(content, preserve_blanks, old, new, replace_all, true, None, None, false).map(|done| (done.text, done.count, done.typographic))
    }

    fn run(content: &str, preserve_blanks: bool, old: &str, new: &str, replace_all: bool) -> Result<(String, usize), ToolError> {
        let (next, count, _) = run_full(content, preserve_blanks, old, new, replace_all)?;
        Ok((next, count))
    }

    #[test]
    fn delete_with_leading_newline_does_not_join_lines() {
        let (next, count) = run("use a;\nuse b;\nuse c;\n", false, "\nuse b;", "", false).unwrap();
        assert_eq!(next, "use a;\nuse c;\n");
        assert_eq!(count, 1);

        let (crlf_next, crlf_count) = run("use a;\r\nuse b;\r\nuse c;\r\n", false, "\nuse b;", "", false).unwrap();
        assert_eq!(crlf_next, "use a;\r\nuse c;\r\n");
        assert_eq!(crlf_count, 1);
    }

    #[test]
    fn delete_mid_line_suffix_does_not_join_next_line() {
        let (next, count) = run("let a = 1; // drop\nlet b = 2;\n", false, " // drop", "", false).unwrap();
        assert_eq!(next, "let a = 1;\nlet b = 2;\n");
        assert_eq!(count, 1);
    }

    #[test]
    fn delete_whole_line_absorbs_its_trailing_break() {
        let (next, count) = run("use a;\nuse b;\nuse c;\n", false, "use b;", "", false).unwrap();
        assert_eq!(next, "use a;\nuse c;\n");
        assert_eq!(count, 1);

        let (first, _) = run("use a;\nuse b;\n", false, "use a;", "", false).unwrap();
        assert_eq!(first, "use b;\n");

        let (rebased, count) = run("a\r\nb\r\nc\r\n", false, "b\nc", "", false).unwrap();
        assert_eq!(rebased, "a\r\n");
        assert_eq!(count, 1);
    }

    #[test]
    fn delete_replace_all_counts_and_replaces_every_occurrence() {
        let (next, count) = run("foo\nx foo y\n", false, "foo", "", true).unwrap();
        assert_eq!(next, "x  y\n");
        assert_eq!(count, 2);
    }

    #[test]
    fn delete_rejects_ambiguous_occurrences_when_only_one_ends_a_line() {
        let err = run("foo bar\nfoo\n", false, "foo", "", false).unwrap_err();
        assert_eq!(err.code, ToolErrorCode::Conflict { matches: 2 });
    }

    #[test]
    fn mid_line_replacement_preserves_trailing_space() {
        let (next, count) = run("let msg = \"Hello \" + name;\n", false, "Hello ", "Hi ", false).unwrap();
        assert_eq!(next, "let msg = \"Hi \" + name;\n");
        assert_eq!(count, 1);

        let (spaced, _) = run("f(Some(&thread),x)\n", false, "Some(&thread),", "Some(&thread), ", false).unwrap();
        assert_eq!(spaced, "f(Some(&thread), x)\n");

        let (multi, _) = run("old\n", false, "old", "let a = 1;  \nlet b = ", false).unwrap();
        assert_eq!(multi, "let a = 1;\nlet b = \n");
    }

    #[test]
    fn preserve_trailing_blanks_keeps_diff_context_lines() {
        let diff = "@@ -1,2 +1,2 @@\n a\n \n+b\n";
        let (next, count) = run(diff, true, "+b\n", " \n+c\n", false).unwrap();
        assert_eq!(next, "@@ -1,2 +1,2 @@\n a\n \n \n+c\n");
        assert_eq!(count, 1);
    }

    #[test]
    fn typographic_rematch_preserves_em_dash_and_nbsp_outside_changed_text() {
        let (next, count, typo) = run_full("a \u{2014} b\n", false, "a - b", "a - c", false).unwrap();
        assert_eq!(next, "a \u{2014} c\n");
        assert_eq!(count, 1);
        assert!(typo);

        let (fr, _, fr_typo) = run_full("inconnu\u{00a0}; suite\n", false, "inconnu ; suite", "absent ; suite", false).unwrap();
        assert_eq!(fr, "absent\u{00a0}; suite\n");
        assert!(fr_typo);

        let (quoted, _, q_typo) = run_full("say \u{201C}hi\u{201D}\n", false, "say \"hi\"", "tell \"bye\"", false).unwrap();
        assert_eq!(quoted, "tell \u{201C}bye\u{201D}\n");
        assert!(q_typo);

        let (_, _, exact_typo) = run_full("a - b\n", false, "a - b", "a - c", false).unwrap();
        assert!(!exact_typo);
    }

    #[test]
    fn occupation_skips_occurrences_written_by_earlier_group_members() {
        let done = apply("x = 10\ny = 2\nx = 1\n", "x = 1", "x = 20", false, true, Some(EditOccurrence { expected: 1, skip: 1 }), None).unwrap();
        assert_eq!(done.text, "x = 10\ny = 2\nx = 20\n");
        assert_eq!((done.count, done.splices), (1, vec![(13, 18, 6)]));

        let err = apply("x = 10\ny = 2\n", "x = 1", "x = 20", false, true, Some(EditOccurrence { expected: 1, skip: 1 }), None).unwrap_err();
        assert_eq!(err.code, ToolErrorCode::Conflict { matches: 0 });
    }

    #[test]
    fn numbered_multi_line_target_applies_and_writes_unnumbered_replacement() {
        let (next, count) = run("fn a() {\n    one();\n    two();\n}\n", false, "2\t    one();\n3\t    two();\n", "    uno();\n    dos();\n", false).unwrap();
        assert_eq!(next, "fn a() {\n    uno();\n    dos();\n}\n");
        assert_eq!(count, 1);

        let (plain_new, _) = run("a\nb\nc\n", false, "1\ta\n2\tb", "x\ny", false).unwrap();
        assert_eq!(plain_new, "x\ny\nc\n");
    }

    #[test]
    fn tab_separated_content_matching_as_written_is_not_stripped() {
        let tsv = "1\talpha\n2\tbeta\n";
        let (next, _) = run(tsv, false, "2\tbeta", "2\tgamma", false).unwrap();
        assert_eq!(next, "1\talpha\n2\tgamma\n");

        // The target matches both as written (rows 1-2) and stripped (rows 3-4): only the written match changes.
        let both = "1\talpha\n2\tbeta\nalpha\nbeta\n";
        let (next, count) = run(both, false, "1\talpha\n2\tbeta", "1\tALPHA\n2\tBETA", false).unwrap();
        assert_eq!(next, "1\tALPHA\n2\tBETA\nalpha\nbeta\n");
        assert_eq!(count, 1);
    }

    #[test]
    fn numbered_target_is_stripped_before_typographic_matching() {
        let (next, _) = run("2\t\u{201C}old\u{201D}\n\"old\"\n", false, "2\t\"old\"", "\"new\"", false).unwrap();
        assert_eq!(next, "2\t\u{201C}old\u{201D}\n\"new\"\n");
    }

    #[test]
    fn numbered_replacement_never_writes_copied_prefixes() {
        let (inserted, _) = run("a\nb\nc\n", false, "1\ta\n2\tb", "1\ta\nX\n2\tb", false).unwrap();
        assert_eq!(inserted, "a\nX\nb\nc\n");
    }

    /// Defect caught: a prefixed new line that copies no target line had its leading number dropped (or the call took
    /// the number for a prefix when every new line carried one), so `10\tAlice` was written as `Alice`.
    #[test]
    fn prefixed_new_lines_not_copied_from_a_numbered_target_fail_with_resend_message() {
        for new in ["10\tAlice\n20\tBob", "1\ta\n2\tnew\n2\tb", "X\n5\tY"] {
            let err = run("a\nb\nc\n", false, "1\ta\n2\tb", new, false).unwrap_err();
            assert!(err.message_for_model.contains("resend the old and new text without line-number prefixes"), "{new:?}: {}", err.message_for_model);
        }
    }

    #[test]
    fn non_consecutive_or_partial_line_numbers_are_not_stripped() {
        for old in ["1\ta\n3\tb", "1\ta\nb", "01\ta\n02\tb", "1 a\n2 b"] {
            let err = run("a\nb\n", false, old, "x", false).unwrap_err();
            assert_eq!(err.code, ToolErrorCode::Conflict { matches: 0 }, "{old:?}");
        }
    }
}
