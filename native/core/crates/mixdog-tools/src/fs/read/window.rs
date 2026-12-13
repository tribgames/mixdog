//! A text file's bytes decoded and rendered as a numbered line window: buffered, streamed, or summarized, with clipped
//! long lines and the binary preview.

use super::*;

pub(super) fn binary_preview(shown: &str, bytes: &[u8], offset: u64, size: u64) -> String {
    let plural = if size == 1 { "" } else { "s" };
    if offset == 0 {
        let hex = bytes.iter().take(BINARY_PREVIEW_BYTES).map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ");
        let hex = if hex.is_empty() { "(empty)".to_owned() } else { hex };
        return format!("{shown}\nbinary, {size} byte{plural}\n{hex}");
    }
    if offset >= size {
        return format!("{shown}\nbinary, {size} byte{plural} (offset {offset} past end of file)");
    }
    let slice = &bytes[..bytes.len().min(BINARY_PREVIEW_BYTES)];
    let hex = slice.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ");
    format!("{shown}\nbinary, {size} byte{plural}, offset {offset} (showing {} bytes)\n{hex}", slice.len())
}

fn empty_file_notice(file_size: u64) -> String {
    format!("(empty file, {file_size} byte{})", if file_size == 1 { "" } else { "s" })
}

pub(super) fn invalid_utf8_note(invalid_bytes: usize) -> String {
    format!("[note: non-UTF-8 text; {invalid_bytes} invalid byte{} replaced with U+FFFD]", if invalid_bytes == 1 { "" } else { "s" })
}

pub(in crate::fs) fn clip_line(line: &str) -> String {
    let total = line.chars().count();
    if total <= MAX_RENDERED_LINE_CHARS {
        return line.to_owned();
    }
    clip_ends(line, line, total)
}

const CLIP_HEAD_CHARS: usize = 1_500;
const CLIP_TAIL_CHARS: usize = 300;
/// Bytes that hold a line's last [`CLIP_TAIL_CHARS`] chars whole, wherever a char they cut began.
pub(super) const CLIP_TAIL_BYTES: usize = CLIP_TAIL_CHARS * 4 + 3;

/// A line of `total` chars shown as the first chars of `head` and the last of `tail`, its start and its end.
fn clip_ends(head: &str, tail: &str, total: usize) -> String {
    let head: String = head.chars().take(CLIP_HEAD_CHARS).collect();
    let tail: String = tail.chars().skip(tail.chars().count().saturating_sub(CLIP_TAIL_CHARS)).collect();
    format!("{head} ... [line truncated: {total} chars total] ... {tail}")
}

/// The chars UTF-8 `bytes` begin, counted without decoding, so a line read in pieces is counted piece by piece.
pub(super) fn char_starts(bytes: &[u8]) -> usize {
    bytes.iter().filter(|&&b| (b as i8) >= -0x40).count()
}

/// `renderReadLine`: the row number, then the line clipped as the read display clips it.
pub(super) fn render_read_line(number: u64, line: &str) -> String {
    format!("{number}→{}", clip_line(line))
}

/// What a rendered window says about the lines it holds.
pub(super) struct WindowFacts {
    /// Lines in the file (buffered reads only).
    pub(super) line_count: u64,
    /// Complete rows shown (buffered reads only).
    pub(super) rendered: u64,
    pub(super) byte_capped: bool,
    /// The middle of the file was elided (a call with no window over the smart cap).
    pub(super) elided: bool,
    /// The rows an elided window kept, as line ranges.
    pub(super) visible: Vec<LineRange>,
    /// First and last line number a streamed window emitted (1-based; 0 when none).
    pub(super) first_emitted: u64,
    pub(super) last_emitted: u64,
}

fn buffered_facts(line_count: u64, rendered: u64, byte_capped: bool) -> WindowFacts {
    WindowFacts { line_count, rendered, byte_capped, elided: false, visible: Vec::new(), first_emitted: 0, last_emitted: 0 }
}

fn unranged_window(rendered: String, e: &Entry, (total, shown_all): (u64, u64), file_size: u64, max: usize) -> (String, WindowFacts) {
    if !e.full
        && let Some((elided, visible)) = smart_read_truncate(&rendered, total, file_size)
    {
        return (elided, WindowFacts { elided: true, visible, ..buffered_facts(total, 0, false) });
    }
    if rendered.len() <= max {
        return (rendered, buffered_facts(total, shown_all, false));
    }
    let mut slice = byte_prefix(&rendered, max);
    let shown_lines = slice.matches('\n').count() as u64;
    // Node appends its marker to the exact byte slice; dropping digits cut from the last row's line number is a
    // deliberate difference in the returned text only, the continuation offset is the same.
    if let Some(at) = slice.rfind('\n')
        && !slice[at + 1..].contains('→')
    {
        slice = &slice[..at];
    }
    let of_file = if file_size > 0 { format!("{} KB file", ((file_size as f64 / 1024.0).round() as u64).max(1)) } else { String::new() };
    let note = if of_file.is_empty() { String::new() } else { format!("{shown_lines} of {total} lines shown ({of_file})") };
    let marker = cap_marker(&format_cap_size(max), &note, Some(e.offset + shown_lines + e.base), "");
    (format!("{slice}\n\n{marker}"), buffered_facts(total, shown_lines, true))
}

/// The buffered read of a window (`renderReadWindow`): numbered rows with the total in the footer,
/// cut by bytes (mid-row, as Node cuts) when they pass the output cap.
pub(super) fn buffered_window(text: &str, e: &Entry, _shown: &str, file_size: u64, max: usize) -> (String, WindowFacts) {
    let (offset, limit, base) = (e.offset, e.limit, e.base);
    if text.is_empty() {
        return (empty_file_notice(file_size), buffered_facts(0, 0, false));
    }
    let mut lines: Vec<&str> = text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
    if let Some(first) = lines.first_mut() {
        *first = first.strip_prefix('\u{feff}').unwrap_or(first);
    }
    if lines.last() == Some(&"") {
        lines.pop();
    }
    let total = lines.len() as u64;
    // A call with no window shows every line; a windowed one the `limit` lines from `offset`.
    let end = if e.ranged { offset.saturating_add(limit).min(total) } else { total };
    let sliced: &[&str] = if offset < end { &lines[offset as usize..end as usize] } else { &[] };
    if e.ranged && sliced.is_empty() && offset >= total {
        return (format!("(no lines in range; file has {total} lines)"), buffered_facts(total, 0, false));
    }
    let rendered = sliced
        .iter()
        .enumerate()
        .map(|(i, l)| if e.full { format!("{}→{l}", offset + i as u64 + 1) } else { render_read_line(offset + i as u64 + 1, l) })
        .collect::<Vec<_>>()
        .join("\n");
    if !e.ranged {
        return unranged_window(rendered, e, (total, sliced.len() as u64), file_size, max);
    }
    let (out, footer, shown_lines, capped) = if rendered.len() > max {
        // Only complete rows are delivered: the prefix ends at its last row break, so a row is never cut mid-line.
        let cut = byte_prefix(&rendered, max);
        let slice = cut.rfind('\n').map_or_else(String::new, |i| cut[..i].to_owned());
        let shown_lines = if slice.is_empty() { 0 } else { slice.matches('\n').count() as u64 + 1 };
        let emitted_end = offset + shown_lines;
        let next = (emitted_end < total).then_some(emitted_end + base);
        (slice, window_marker("lines", offset + 1, emitted_end, Some(total), next, Some(max)), shown_lines, true)
    } else {
        let emitted_end = offset + sliced.len() as u64;
        let next = (emitted_end < total).then_some(emitted_end + base);
        (rendered, window_marker("lines", offset + 1, emitted_end, Some(total), next, None), sliced.len() as u64, false)
    };
    (format!("{out}{}{footer}", if out.is_empty() { "" } else { "\n" }), buffered_facts(total, shown_lines, capped))
}

/// `streamSmartReadSummary` over a text held whole: the first 1200 and last 400 rows around a
/// marker, shrunk by whole rows (a quarter at a time, the larger side first) until they fit the
/// output cap. `None` when no row needs eliding. Also the line ranges shown and the line count.
pub(super) fn smart_stream_summary(text: &str, file_size: u64) -> Option<(String, Vec<LineRange>, u64)> {
    const HEAD: usize = 1200;
    const TAIL: usize = 400;
    let mut lines: Vec<&str> = text.split('\n').collect();
    if lines.last() == Some(&"") {
        lines.pop();
    }
    let total = lines.len();
    let head_count = HEAD.min(total);
    let tail_start = head_count.max(total.saturating_sub(TAIL));
    if tail_start == head_count {
        return None;
    }
    let raw = |i: usize| {
        let line = lines[i].strip_suffix('\r').unwrap_or(lines[i]);
        if i == 0 { line.strip_prefix('\u{feff}').unwrap_or(line) } else { line }
    };
    let head_rows: Vec<String> = (0..head_count).map(|i| render_read_line(i as u64 + 1, raw(i))).collect();
    let tail_rows: Vec<String> = (tail_start..total).map(|i| render_read_line(i as u64 + 1, raw(i))).collect();
    let kb = ((file_size as f64 / 1024.0).round() as u64).max(1);
    let limit = if file_size > output_max_bytes() as u64 { format_cap_size(output_max_bytes()) } else { "2000 lines".to_owned() };
    let marker = cap_marker(&limit, &format!("{total} lines / {kb} KB"), None, "read located windows with {file_path, offset, limit}");
    let (mut head_take, mut tail_take) = (head_rows.len(), tail_rows.len());
    let out = loop {
        let out = format!("{}\n{marker}\n{}", head_rows[..head_take].join("\n"), tail_rows[tail_rows.len() - tail_take..].join("\n"));
        if out.len() <= output_max_bytes() || (head_take <= 1 && tail_take <= 1) {
            break out;
        }
        if head_take >= tail_take && head_take > 1 {
            head_take = ((head_take as f64 * 0.75).floor() as usize).max(1);
        } else if tail_take > 1 {
            tail_take = ((tail_take as f64 * 0.75).floor() as usize).max(1);
        } else {
            break out;
        }
    };
    let mut shown = Vec::new();
    if head_take > 0 {
        shown.push(LineRange { start: 1, end: Some(head_take as u64) });
    }
    if tail_take > 0 {
        shown.push(LineRange { start: (total - tail_take) as u64 + 1, end: Some(total as u64) });
    }
    Some((out, merge_ranges(&shown), total as u64))
}
/// `smartReadTruncate`: a window with no bounds over 2000 lines (or 50 KB) keeps its first 1200
/// and last 400 rows around a marker naming the omitted ones.
fn smart_read_truncate(rendered: &str, total_lines: u64, file_bytes: u64) -> Option<(String, Vec<LineRange>)> {
    const MAX_LINES: u64 = 2000;
    const HEAD_LINES: usize = 1200;
    const TAIL_LINES: usize = 400;
    let over_bytes = file_bytes > output_max_bytes() as u64;
    if !over_bytes && total_lines <= MAX_LINES {
        return None;
    }
    let rows: Vec<&str> = rendered.split('\n').collect();
    let head = HEAD_LINES.min(rows.len());
    let tail_start = head.max(rows.len().saturating_sub(TAIL_LINES));
    if tail_start == head {
        return None;
    }
    let kb = ((file_bytes as f64 / 1024.0).round() as u64).max(1);
    let limit = if over_bytes { format_cap_size(output_max_bytes()) } else { format!("{MAX_LINES} lines") };
    let shown = format!("lines {}-{tail_start} of {total_lines} omitted ({kb} KB file)", head + 1);
    let marker = cap_marker(&limit, &shown, Some(head as u64 + 1), "");
    let kept = [LineRange { start: 1, end: Some(head as u64) }, LineRange { start: tail_start as u64 + 1, end: Some(rows.len() as u64) }];
    Some((format!("{}\n{marker}\n{}", rows[..head].join("\n"), rows[tail_start..].join("\n")), merge_ranges(&kept)))
}

/// What a line read only up to the collector's cap had in all: its chars, and its last [`CLIP_TAIL_BYTES`] bytes.
#[derive(Clone, Copy)]
pub(super) struct Cut<'a> {
    chars: usize,
    tail: &'a [u8],
}

/// The [`Cut`] of a line of `len` bytes and `chars` chars ending in `tail`, a final CR dropped; `None` within the cap.
pub(super) fn cut_of(len: usize, chars: usize, tail: &[u8]) -> Option<Cut<'_>> {
    (len > output_max_bytes()).then(|| {
        let kept = tail.strip_suffix(b"\r").unwrap_or(tail);
        Cut { chars: chars - usize::from(kept.len() < tail.len()), tail: kept }
    })
}

/// The line collector of a streamed window (`createReadLineCollector`): rows until the limit or
/// until the body budget, with a footer that knows no total. Fed one line at a time, so a file
/// need not be held whole.
pub(super) struct Collector {
    offset: u64,
    limit: u64,
    body_bytes: usize,
    max_output: usize,
    file_size: u64,
    total_lines: Option<u64>,
    line_idx: u64,
    collected: Vec<String>,
    bytes: usize,
    first_emitted: u64,
    last_emitted: u64,
    truncated: bool,
    stopped_at_limit: bool,
    invalid_bytes: usize,
    /// The coordinate base of the continuation offset the footer names.
    base: u64,
}

impl Collector {
    pub(super) fn new(file_size: u64, offset: u64, limit: u64, max_output: usize, base: u64) -> Self {
        Self {
            base,
            offset,
            limit,
            body_bytes: (max_output - (max_output / 3).min(384)).max(1),
            max_output,
            file_size,
            total_lines: None,
            line_idx: 0,
            collected: Vec::new(),
            bytes: 0,
            first_emitted: 0,
            last_emitted: 0,
            truncated: false,
            stopped_at_limit: false,
            invalid_bytes: 0,
        }
    }

    pub(super) fn done(&self) -> bool {
        self.truncated || self.stopped_at_limit
    }

    /// Whether the next line is before the window and need not be kept.
    pub(super) fn skipping(&self) -> bool {
        !self.done() && self.line_idx < self.offset
    }

    /// One line, without its newline: `raw`, or its first bytes when `cut` tells what followed them. A line is collected
    /// up to 50 KiB; the display clips it further, counting and ending it as the whole line.
    pub(super) fn push(&mut self, raw: &[u8], cut: Option<Cut<'_>>) {
        if self.done() {
            return;
        }
        if self.line_idx < self.offset {
            self.line_idx += 1;
            return;
        }
        let cap = output_max_bytes();
        let cut = cut.or_else(|| (raw.len() > cap).then(|| Cut { chars: char_starts(raw), tail: &raw[raw.len() - CLIP_TAIL_BYTES.min(raw.len())..] }));
        let bom = usize::from(self.line_idx == 0 && raw.starts_with("\u{feff}".as_bytes()));
        let (mut line, invalid) = decode_utf8_counting(&raw[..raw.len().min(cap)]);
        self.invalid_bytes += invalid;
        if self.line_idx == 0
            && let Some(rest) = line.strip_prefix('\u{feff}')
        {
            line = rest.to_owned();
        }
        // A line past a full window is what makes the window continue; the window alone cannot say.
        if self.collected.len() as u64 >= self.limit {
            self.stopped_at_limit = true;
            return;
        }
        let row = match cut {
            Some(Cut { chars, tail }) if chars.saturating_sub(bom) > MAX_RENDERED_LINE_CHARS => {
                format!("{}→{}", self.line_idx + 1, clip_ends(&line, &String::from_utf8_lossy(tail), chars.saturating_sub(bom)))
            }
            _ => render_read_line(self.line_idx + 1, &line),
        };
        self.bytes += row.len() + 1;
        if self.bytes > self.body_bytes {
            self.truncated = true;
            return;
        }
        self.collected.push(row);
        if self.first_emitted == 0 {
            self.first_emitted = self.line_idx + 1;
        }
        self.last_emitted = self.line_idx + 1;
        self.line_idx += 1;
    }

    pub(super) fn finish(self) -> (String, WindowFacts) {
        let offset = self.offset;
        let mut out = self.collected.join("\n");
        if self.truncated {
            let next = if self.last_emitted == 0 { offset } else { self.last_emitted } + self.base;
            let kb = (self.file_size as f64 / 1024.0).round().max(1.0) as u64;
            let of_file = match (self.total_lines, self.file_size > 0) {
                (Some(total), true) => format!("{total} lines, {kb} KB file"),
                (None, true) => format!("{kb} KB file"),
                (Some(total), false) => format!("{total} lines"),
                (None, false) => String::new(),
            };
            out.push_str(&format!("\n\n{}", cap_marker(&format_cap_size(self.max_output), &of_file, Some(next), "")));
        } else if self.collected.len() as u64 >= self.limit && !self.collected.is_empty() {
            let shown = self.collected.len() as u64;
            let next = self.stopped_at_limit.then_some(offset + shown + self.base);
            out.push_str(&format!(
                "{}{}",
                if out.is_empty() { "" } else { "\n" },
                window_marker("lines", offset + 1, offset + shown, self.total_lines, next, None)
            ));
        } else if out.is_empty() && self.file_size == 0 {
            out = empty_file_notice(0);
        } else if out.is_empty() && offset >= self.line_idx {
            out = format!("(no lines in range; file has {} lines)", self.total_lines.unwrap_or(self.line_idx));
        }
        if self.invalid_bytes > 0 && self.total_lines.is_none() && !out.is_empty() {
            out = format!("{}\n{out}", invalid_utf8_note(self.invalid_bytes));
        }
        (
            out,
            WindowFacts {
                line_count: self.total_lines.unwrap_or(0),
                rendered: 0,
                byte_capped: false,
                elided: false,
                visible: Vec::new(),
                first_emitted: self.first_emitted,
                last_emitted: self.last_emitted,
            },
        )
    }
}

/// The streamed read of a window of text already in memory.
pub(super) fn stream_window(text: &str, file_size: u64, offset: u64, limit: u64, max_output: usize, base: u64) -> (String, WindowFacts) {
    let mut lines = text.split('\n').collect::<Vec<_>>();
    if lines.last() == Some(&"") {
        lines.pop();
    }
    let total = lines.len() as u64;
    let mut c = Collector::new(file_size, offset, limit, max_output, base);
    c.total_lines = Some(total);
    for line in lines {
        c.push(line.strip_suffix('\r').unwrap_or(line).as_bytes(), None);
        if c.done() {
            break;
        }
    }
    c.finish()
}

/// The hash of a file's decoded text, as the read state keeps it (`None` for a binary file).
pub(in crate::fs) fn content_hash_of(bytes: &[u8]) -> Option<String> {
    match decode_for_read(bytes) {
        ReadText::Text { text, .. } => Some(hash_text(&text)),
        ReadText::Binary => None,
    }
}

/// What `read` makes of a file's bytes.
pub(super) enum ReadText {
    Binary,
    Text { text: String, utf16: bool, invalid_bytes: usize },
}

/// `detectReadEncodingFromBuffer`: a UTF-16 byte-order mark and whether it is little-endian.
pub(super) fn utf16_bom(bytes: &[u8]) -> Option<bool> {
    match bytes {
        [0xff, 0xfe, ..] => Some(true),
        [0xfe, 0xff, ..] => Some(false),
        _ => None,
    }
}

/// Decode `bytes` as UTF-8, replacing invalid sequences with U+FFFD and returning the count of
/// replaced bytes. Fast-paths valid UTF-8 with a single check.
fn decode_utf8_counting(bytes: &[u8]) -> (String, usize) {
    let mut out = String::new();
    let mut invalid_bytes = 0usize;
    let mut rest = bytes;
    while !rest.is_empty() {
        match std::str::from_utf8(rest) {
            Ok(valid) => {
                if out.is_empty() {
                    return (valid.to_owned(), 0);
                }
                out.push_str(valid);
                break;
            }
            Err(err) => {
                let valid_up_to = err.valid_up_to();
                if out.is_empty() {
                    out.reserve(bytes.len());
                }
                out.push_str(std::str::from_utf8(&rest[..valid_up_to]).expect("valid UTF-8 prefix"));
                out.push('\u{fffd}');
                let bad_len = err.error_len().unwrap_or(rest.len() - valid_up_to);
                invalid_bytes += bad_len;
                rest = &rest[valid_up_to + bad_len..];
            }
        }
    }
    (out, invalid_bytes)
}

/// The binary test and the decode of a read (`isBinaryBuffer`, `decodeReadBuffer`): a UTF-16 BOM
/// is text; otherwise a NUL in the first 64 KiB (or in the last 4 KiB of a longer file), or a
/// high density of non-text control bytes (alone or combined with high invalid UTF-8), is binary;
/// text decodes as UTF-8 while counting replaced bytes.
pub(super) fn decode_for_read(bytes: &[u8]) -> ReadText {
    if let Some(little) = utf16_bom(bytes) {
        let body = &bytes[2..];
        let units: Vec<u16> =
            body.as_chunks::<2>().0.iter().map(|p| if little { u16::from_le_bytes([p[0], p[1]]) } else { u16::from_be_bytes([p[0], p[1]]) }).collect();
        let mut text = String::with_capacity(units.len());
        let mut invalid_bytes = 0usize;
        for r in char::decode_utf16(units) {
            match r {
                Ok(c) => text.push(c),
                Err(_) => {
                    text.push('\u{fffd}');
                    invalid_bytes += 2;
                }
            }
        }
        return ReadText::Text { text, utf16: true, invalid_bytes };
    }
    let head = bytes.len().min(64 * 1024);
    let head_slice = &bytes[..head];
    let has_nul = head_slice.contains(&0) || (bytes.len() > head && bytes.len() > 4096 && bytes[bytes.len() - 4096..].contains(&0));
    if has_nul {
        return ReadText::Binary;
    }
    let suspicious_ctrl = head_slice.iter().filter(|&&b| matches!(b, 0x01..=0x08 | 0x0e..=0x1a | 0x1c..=0x1f)).count();
    if head >= 16 && suspicious_ctrl * 10 > head {
        return ReadText::Binary;
    }
    let (text, invalid_bytes) = decode_utf8_counting(bytes);
    if head >= 16 && invalid_bytes * 10 > bytes.len() * 3 && suspicious_ctrl * 100 >= head * 2 {
        return ReadText::Binary;
    }
    ReadText::Text { text, utf16: false, invalid_bytes }
}
