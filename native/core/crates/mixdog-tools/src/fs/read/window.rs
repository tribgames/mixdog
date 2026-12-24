//! A text file's bytes decoded and rendered as a numbered line window: buffered, streamed, or summarized, with clipped
//! long lines and the binary preview.

use std::fmt::Write as _;

use mixdog_protocol::media::MediaFacts;
use mixdog_protocol::media::MediaKind;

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

/// What an audio or video file is, in place of its bytes; `None` for a file that is neither.
pub(super) fn media_notice(shown: &str, facts: Option<MediaFacts>, size: u64) -> Option<String> {
    let MediaFacts { format, seconds } = facts?;
    let length = seconds.map_or_else(
        || "length unknown".to_owned(),
        |seconds| {
            let seconds = seconds.round() as u64;
            format!("{}:{:02} long", seconds / 60, seconds % 60)
        },
    );
    let taken_in = match format.kind {
        MediaKind::Audio => "heard",
        MediaKind::Video => "seen",
    };
    let plural = if size == 1 { "" } else { "s" };
    Some(format!("{shown}\n{}, {length}, {size} byte{plural}. It must be attached to a message to be {taken_in}; read does not play it.", format.description()))
}

/// How much of the end of a file past the buffered cap its length is looked for in.
pub(super) const HUGE_MEDIA_TAIL: u64 = 64 * 1024;

/// A file of `len` bytes of which only the start and the end are at hand; a read between them fails.
struct Ends<'a> {
    head: &'a [u8],
    tail: &'a [u8],
    len: u64,
    at: u64,
}

impl std::io::Read for Ends<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let tail_at = self.len.saturating_sub(self.tail.len() as u64);
        let left = if self.at >= self.len {
            &[][..]
        } else if self.at >= tail_at {
            &self.tail[(self.at - tail_at) as usize..]
        } else {
            self.head.get(self.at as usize..).filter(|left| !left.is_empty()).ok_or(std::io::ErrorKind::UnexpectedEof)?
        };
        let count = left.len().min(buffer.len());
        buffer[..count].copy_from_slice(&left[..count]);
        self.at += count as u64;
        Ok(count)
    }
}

impl std::io::Seek for Ends<'_> {
    fn seek(&mut self, to: std::io::SeekFrom) -> std::io::Result<u64> {
        self.at = match to {
            std::io::SeekFrom::Start(at) => at,
            std::io::SeekFrom::End(by) => self.len.saturating_add_signed(by),
            std::io::SeekFrom::Current(by) => self.at.saturating_add_signed(by),
        };
        Ok(self.at)
    }
}

/// [`media_notice`] of a file too large to hold, from its two ends.
pub(super) fn huge_media_notice(shown: &str, head: &[u8], tail: &[u8], len: u64) -> Option<String> {
    let whole = probe_media(Ends { head, tail, len, at: 0 }, "", shown);
    // A length measured over the head alone would be the head's.
    let facts = whole.or_else(|| Some(MediaFacts { seconds: None, ..probe_media(std::io::Cursor::new(head), "", shown)? }));
    media_notice(shown, facts, len)
}

fn empty_file_notice(file_size: u64) -> String {
    format!("(empty file, {file_size} byte{})", if file_size == 1 { "" } else { "s" })
}

pub(super) fn invalid_utf8_note(invalid_bytes: usize) -> String {
    format!("[note: non-UTF-8 text; {invalid_bytes} invalid byte{} replaced with U+FFFD]", if invalid_bytes == 1 { "" } else { "s" })
}

pub(in crate::fs) fn clip_line(line: &str) -> String {
    if line.len() <= MAX_RENDERED_LINE_CHARS {
        return line.to_owned();
    }
    let mut out = String::new();
    push_clipped_str(&mut out, line);
    out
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

fn push_clipped_str(out: &mut String, line: &str) {
    if line.len() <= MAX_RENDERED_LINE_CHARS {
        out.push_str(line);
        return;
    }
    let mut chars = line.char_indices();
    let mut count = 0_usize;
    let mut head_end = line.len();
    while let Some((idx, _)) = chars.next() {
        if count == CLIP_HEAD_CHARS {
            head_end = idx;
        }
        count += 1;
        if count > MAX_RENDERED_LINE_CHARS {
            let total = count + chars.count();
            let tail_start = line.char_indices().rev().nth(CLIP_TAIL_CHARS - 1).map_or(0, |(i, _)| i);
            out.push_str(&line[..head_end]);
            let _ = write!(out, " ... [line truncated: {total} chars total] ... ");
            out.push_str(&line[tail_start..]);
            return;
        }
    }
    out.push_str(line);
}

fn push_clipped_row(out: &mut String, number: u64, line: &str) {
    let _ = write!(out, "{number}→");
    push_clipped_str(out, line);
}

fn push_str_full_bounded(out: &mut String, number: u64, line: &str, max: usize) {
    let _ = write!(out, "{number}→");
    if out.len() > max {
        return;
    }
    let need = max - out.len();
    if line.len() <= need {
        out.push_str(line);
        return;
    }
    let prefix = byte_prefix(line, need);
    out.push_str(prefix);
    if let Some(c) = line[prefix.len()..].chars().next() {
        out.push(c);
    }
}

fn push_utf16_clipped_row(out: &mut String, number: u64, pairs: &[[u8; 2]], little: bool) {
    let _ = write!(out, "{number}→");
    if pairs.len() <= MAX_RENDERED_LINE_CHARS {
        for r in char::decode_utf16(utf16_pair_units(pairs, little)) {
            out.push(r.unwrap_or('\u{fffd}'));
        }
        return;
    }
    let mut decoded = char::decode_utf16(utf16_pair_units(pairs, little)).map(|r| r.unwrap_or('\u{fffd}'));
    let mut head = String::with_capacity(MAX_RENDERED_LINE_CHARS);
    let mut head_end = 0_usize;
    let mut count = 0_usize;
    while let Some(c) = decoded.next() {
        if count == CLIP_HEAD_CHARS {
            head_end = head.len();
        }
        if count == MAX_RENDERED_LINE_CHARS {
            let mut tail_ring = ['\0'; CLIP_TAIL_CHARS];
            for (slot, tc) in tail_ring.iter_mut().zip(head.chars().skip(MAX_RENDERED_LINE_CHARS - CLIP_TAIL_CHARS)) {
                *slot = tc;
            }
            head.truncate(head_end);
            let mut ring_pos = 0_usize;
            tail_ring[ring_pos] = c;
            ring_pos = (ring_pos + 1) % CLIP_TAIL_CHARS;
            count += 1;
            for next_c in decoded {
                tail_ring[ring_pos] = next_c;
                ring_pos = (ring_pos + 1) % CLIP_TAIL_CHARS;
                count += 1;
            }
            out.push_str(&head);
            let _ = write!(out, " ... [line truncated: {count} chars total] ... ");
            for &tc in &tail_ring[ring_pos..] {
                out.push(tc);
            }
            for &tc in &tail_ring[..ring_pos] {
                out.push(tc);
            }
            return;
        }
        head.push(c);
        count += 1;
    }
    out.push_str(&head);
}

fn push_utf16_full_bounded(out: &mut String, number: u64, pairs: &[[u8; 2]], little: bool, max: usize) {
    let _ = write!(out, "{number}→");
    if out.len() > max {
        return;
    }
    for r in char::decode_utf16(utf16_pair_units(pairs, little)) {
        out.push(r.unwrap_or('\u{fffd}'));
        if out.len() > max {
            break;
        }
    }
}

/// The chars UTF-8 `bytes` begin, counted without decoding, so a line read in pieces is counted piece by piece.
pub(super) fn char_starts(bytes: &[u8]) -> usize {
    bytes.iter().filter(|&&b| (b as i8) >= -0x40).count()
}

/// `renderReadLine`: the row number, then the line clipped as the read display clips it.
pub(super) fn render_read_line(number: u64, line: &str) -> String {
    let mut out = String::with_capacity(line.len().min(MAX_RENDERED_LINE_CHARS) + 16);
    push_clipped_row(&mut out, number, line);
    out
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

trait BufferedLine {
    fn push_clipped(&self, out: &mut String, number: u64);
    fn push_full_bounded(&self, out: &mut String, number: u64, max: usize);
}

impl BufferedLine for &str {
    fn push_clipped(&self, out: &mut String, number: u64) {
        push_clipped_row(out, number, self);
    }

    fn push_full_bounded(&self, out: &mut String, number: u64, max: usize) {
        push_str_full_bounded(out, number, self, max);
    }
}

struct Utf16Line<'a> {
    pairs: &'a [[u8; 2]],
    little: bool,
}

impl BufferedLine for Utf16Line<'_> {
    fn push_clipped(&self, out: &mut String, number: u64) {
        push_utf16_clipped_row(out, number, self.pairs, self.little);
    }

    fn push_full_bounded(&self, out: &mut String, number: u64, max: usize) {
        push_utf16_full_bounded(out, number, self.pairs, self.little, max);
    }
}

/// Counts lines with `buffered_window`'s exact BOM/CRLF/trailing-empty normalization, without allocating.
fn buffered_line_count(text: &str) -> u64 {
    if text.is_empty() {
        return 0;
    }
    let newlines = text.as_bytes().iter().filter(|&&b| b == b'\n').count() as u64;
    let last_seg = match text.rfind('\n') {
        Some(pos) => &text[pos + 1..],
        None => text,
    };
    let mut last = last_seg.strip_suffix('\r').unwrap_or(last_seg);
    if newlines == 0 {
        last = last.strip_prefix('\u{feff}').unwrap_or(last);
    }
    newlines + u64::from(!last.is_empty())
}

struct BufferedLines<'a> {
    rest: &'a str,
    line_idx: usize,
    done: bool,
}

impl<'a> BufferedLines<'a> {
    fn new(text: &'a str) -> Self {
        Self { rest: text, line_idx: 0, done: text.is_empty() }
    }
}

impl<'a> Iterator for BufferedLines<'a> {
    type Item = (usize, &'a str);

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        let (raw, has_nl) = match self.rest.split_once('\n') {
            Some((line, tail)) => {
                self.rest = tail;
                (line, true)
            }
            None => {
                self.done = true;
                (self.rest, false)
            }
        };
        let mut line = raw.strip_suffix('\r').unwrap_or(raw);
        let idx = self.line_idx;
        self.line_idx += 1;
        if idx == 0 {
            line = line.strip_prefix('\u{feff}').unwrap_or(line);
        }
        if !has_nl && line.is_empty() {
            return None;
        }
        Some((idx, line))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Utf16Scan {
    pub(super) total: u64,
    pub(super) tail_lines: u64,
    pub(super) invalid_bytes: usize,
}

#[inline]
fn utf16_unit(pair: [u8; 2], little: bool) -> u16 {
    if little { u16::from_le_bytes(pair) } else { u16::from_be_bytes(pair) }
}

fn utf16_pair_units(pairs: &[[u8; 2]], little: bool) -> impl Iterator<Item = u16> + '_ {
    pairs.iter().map(move |&pair| utf16_unit(pair, little))
}

/// Single-pass scan over UTF-16 code-unit pairs (after the leading BOM): counts buffered rows,
/// `str::lines`-equivalent tail rows, and unpaired-surrogate bytes without allocating.
pub(super) fn scan_utf16(pairs: &[[u8; 2]], little: bool) -> Utf16Scan {
    if pairs.is_empty() {
        return Utf16Scan { total: 0, tail_lines: 0, invalid_bytes: 0 };
    }
    let mut newlines = 0_u64;
    let mut last_after_nl = 0_usize;
    let mut invalid_bytes = 0_usize;
    let mut pending_high = false;
    for (i, &pair) in pairs.iter().enumerate() {
        let u = utf16_unit(pair, little);
        if pending_high {
            if (0xDC00..=0xDFFF).contains(&u) {
                pending_high = false;
                continue;
            }
            invalid_bytes += 2;
            pending_high = false;
        }
        if (0xD800..=0xDBFF).contains(&u) {
            pending_high = true;
        } else if (0xDC00..=0xDFFF).contains(&u) {
            invalid_bytes += 2;
        } else if u == 0x000A {
            newlines += 1;
            last_after_nl = i + 1;
        }
    }
    if pending_high {
        invalid_bytes += 2;
    }
    let tail_lines = newlines + u64::from(utf16_unit(pairs[pairs.len() - 1], little) != 0x000A);
    let mut last_start = last_after_nl;
    let mut last_end = pairs.len();
    if last_end > last_start && utf16_unit(pairs[last_end - 1], little) == 0x000D {
        last_end -= 1;
    }
    if newlines == 0 && last_end > last_start && utf16_unit(pairs[last_start], little) == 0xFEFF {
        last_start += 1;
    }
    let total = newlines + u64::from(last_end > last_start);
    Utf16Scan { total, tail_lines, invalid_bytes }
}

struct Utf16Lines<'a> {
    pairs: &'a [[u8; 2]],
    little: bool,
    pos: usize,
    line_idx: usize,
    done: bool,
}

impl<'a> Utf16Lines<'a> {
    fn new(pairs: &'a [[u8; 2]], little: bool) -> Self {
        Self { pairs, little, pos: 0, line_idx: 0, done: pairs.is_empty() }
    }
}

impl<'a> Iterator for Utf16Lines<'a> {
    type Item = (usize, Utf16Line<'a>);

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        let mut start = self.pos;
        let mut end = start;
        while end < self.pairs.len() && utf16_unit(self.pairs[end], self.little) != 0x000A {
            end += 1;
        }
        let has_nl = end < self.pairs.len();
        self.pos = if has_nl { end + 1 } else { self.pairs.len() };
        if !has_nl {
            self.done = true;
        }
        if end > start && utf16_unit(self.pairs[end - 1], self.little) == 0x000D {
            end -= 1;
        }
        let idx = self.line_idx;
        self.line_idx += 1;
        if idx == 0 && end > start && utf16_unit(self.pairs[start], self.little) == 0xFEFF {
            start += 1;
        }
        if !has_nl && start == end {
            return None;
        }
        Some((idx, Utf16Line { pairs: &self.pairs[start..end], little: self.little }))
    }
}

/// Rendered row prefix retained from a buffered read so smaller batch budgets can re-cut in memory
/// without keeping the raw file bytes or decoding the whole file.
pub(super) struct BufferedPrefix {
    rendered: String,
    limit: usize,
    overflowed: bool,
    total: u64,
    selected: u64,
}

impl BufferedPrefix {
    pub(super) fn byte_len(&self) -> usize {
        self.rendered.len()
    }

    pub(super) fn render(&self, e: &Entry, file_size: u64, max: usize) -> (String, WindowFacts) {
        assert!(!self.overflowed || max <= self.limit, "rebudget only shrinks output budget");
        let capped = self.overflowed || self.rendered.len() > max;
        finish_buffered_rows(self.rendered.clone(), capped, self.total, self.selected, e, file_size, max)
    }
}

fn finish_buffered_rows(mut out: String, capped: bool, total: u64, selected: u64, e: &Entry, file_size: u64, max: usize) -> (String, WindowFacts) {
    let (offset, base) = (e.offset, e.base);
    if !e.ranged {
        if !capped {
            return (out, buffered_facts(total, selected, false));
        }
        let mut slice = byte_prefix(&out, max);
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
        let marker = cap_marker(&format_cap_size(max), &note, Some(offset + shown_lines + base), "");
        return (format!("{slice}\n\n{marker}"), buffered_facts(total, shown_lines, true));
    }

    let (footer, shown_lines) = if capped {
        // Only complete rows are delivered: the prefix ends at its last row break, so a row is never cut mid-line.
        let cut = byte_prefix(&out, max);
        let slice_len = cut.rfind('\n').unwrap_or(0);
        out.truncate(slice_len);
        let shown_lines = if out.is_empty() { 0 } else { out.as_bytes().iter().filter(|&&b| b == b'\n').count() as u64 + 1 };
        let emitted_end = offset + shown_lines;
        let next = (emitted_end < total).then_some(emitted_end + base);
        (window_marker("lines", offset + 1, emitted_end, Some(total), next, Some(max)), shown_lines)
    } else {
        let emitted_end = offset + selected;
        let next = (emitted_end < total).then_some(emitted_end + base);
        (window_marker("lines", offset + 1, emitted_end, Some(total), next, None), selected)
    };
    if !out.is_empty() {
        out.push('\n');
    }
    out.push_str(&footer);
    (out, buffered_facts(total, shown_lines, capped))
}

/// Renders a buffered window from a lazy line stream without materializing all line descriptors or
/// rendering skipped/omitted rows.
fn render_buffered_window<L: BufferedLine>(
    total: u64,
    lines: impl Iterator<Item = (usize, L)>,
    e: &Entry,
    file_size: u64,
    max: usize,
    capture_prefix: bool,
) -> (String, WindowFacts, Option<BufferedPrefix>) {
    let (offset, limit) = (e.offset, e.limit);
    let end = if e.ranged { offset.saturating_add(limit).min(total) } else { total };
    let selected = end.saturating_sub(offset);
    if e.ranged && selected == 0 && offset >= total {
        return (format!("(no lines in range; file has {total} lines)"), buffered_facts(total, 0, false), None);
    }

    if !e.ranged && !e.full {
        const MAX_LINES: u64 = 2000;
        const HEAD_LINES: usize = 1200;
        const TAIL_LINES: usize = 400;
        let over_bytes = file_size > output_max_bytes() as u64;
        let row_count = selected as usize;
        if (over_bytes || total > MAX_LINES) && row_count > 0 {
            let head = HEAD_LINES.min(row_count);
            let tail_start = head.max(row_count.saturating_sub(TAIL_LINES));
            if tail_start > head {
                let mut out = String::new();
                let mut first_tail = true;
                let mut marker_written = false;
                let offset_idx = offset as usize;
                let head_end_idx = offset_idx + head;
                let tail_start_idx = offset_idx + tail_start;
                let end_idx = end as usize;
                let kb = ((file_size as f64 / 1024.0).round() as u64).max(1);
                let limit_label = if over_bytes { format_cap_size(output_max_bytes()) } else { format!("{MAX_LINES} lines") };
                let shown = format!("lines {}-{tail_start} of {total} omitted ({kb} KB file)", head + 1);
                let marker = cap_marker(&limit_label, &shown, Some(head as u64 + 1), "");
                for (idx, line) in lines {
                    if idx < offset_idx {
                        continue;
                    }
                    if idx >= end_idx {
                        break;
                    }
                    if idx < head_end_idx {
                        if idx > offset_idx {
                            out.push('\n');
                        }
                        line.push_clipped(&mut out, idx as u64 + 1);
                    } else if idx >= tail_start_idx {
                        if !marker_written {
                            out.push('\n');
                            out.push_str(&marker);
                            out.push('\n');
                            marker_written = true;
                        }
                        if !first_tail {
                            out.push('\n');
                        }
                        first_tail = false;
                        line.push_clipped(&mut out, idx as u64 + 1);
                    }
                }
                let kept = [LineRange { start: 1, end: Some(head as u64) }, LineRange { start: tail_start as u64 + 1, end: Some(row_count as u64) }];
                return (out, WindowFacts { elided: true, visible: merge_ranges(&kept), ..buffered_facts(total, 0, false) }, None);
            }
        }
    }

    let mut out = String::new();
    let mut appended = 0_u64;
    let mut capped = false;
    if selected > 0 {
        for (idx, line) in lines {
            let idx_u64 = idx as u64;
            if idx_u64 < offset {
                continue;
            }
            if idx_u64 >= end {
                break;
            }
            if appended > 0 {
                out.push('\n');
                if out.len() > max {
                    capped = true;
                    break;
                }
            }
            if e.full {
                line.push_full_bounded(&mut out, idx_u64 + 1, max);
            } else {
                line.push_clipped(&mut out, idx_u64 + 1);
            }
            appended += 1;
            if out.len() > max {
                capped = true;
                break;
            }
        }
    }

    let prefix = capture_prefix.then(|| BufferedPrefix {
        rendered: if capped { byte_prefix(&out, max).to_owned() } else { out.clone() },
        limit: max,
        overflowed: capped,
        total,
        selected,
    });
    let (out, facts) = finish_buffered_rows(out, capped, total, selected, e, file_size, max);
    (out, facts, prefix)
}

/// The buffered read of a window (`renderReadWindow`): numbered rows with the total in the footer,
/// cut by bytes (mid-row, as Node cuts) when they pass the output cap.
pub(super) fn buffered_window(text: &str, e: &Entry, file_size: u64, max: usize) -> (String, WindowFacts) {
    if text.is_empty() {
        return (empty_file_notice(file_size), buffered_facts(0, 0, false));
    }
    let (out, facts, _) = render_buffered_window(buffered_line_count(text), BufferedLines::new(text), e, file_size, max, false);
    (out, facts)
}

/// Direct buffered window rendering over UTF-16 code-unit pairs (after the leading BOM), decoding
/// only rows that enter the output and optionally capturing a `<= max`-byte prefix for batch re-budgeting.
pub(super) fn buffered_utf16_window_with_prefix(
    pairs: &[[u8; 2]],
    little: bool,
    total: u64,
    e: &Entry,
    file_size: u64,
    max: usize,
    capture_prefix: bool,
) -> (String, WindowFacts, Option<BufferedPrefix>) {
    if pairs.is_empty() {
        return (empty_file_notice(file_size), buffered_facts(0, 0, false), None);
    }
    render_buffered_window(total, Utf16Lines::new(pairs, little), e, file_size, max, capture_prefix)
}

#[cfg(test)]
fn buffered_utf16_window(pairs: &[[u8; 2]], little: bool, total: u64, e: &Entry, file_size: u64, max: usize) -> (String, WindowFacts) {
    let (out, facts, _) = buffered_utf16_window_with_prefix(pairs, little, total, e, file_size, max, false);
    (out, facts)
}

fn split_line_count(text: &str) -> usize {
    if text.is_empty() { 0 } else { text.as_bytes().iter().filter(|&&b| b == b'\n').count() + usize::from(!text.ends_with('\n')) }
}

/// `streamSmartReadSummary` over a text held whole: the first 1200 and last 400 rows around a
/// marker, shrunk by whole rows (a quarter at a time, the larger side first) until they fit the
/// output cap. `None` when no row needs eliding. Also the line ranges shown and the line count.
pub(super) fn smart_stream_summary(text: &str, file_size: u64) -> Option<(String, Vec<LineRange>, u64)> {
    const HEAD: usize = 1200;
    const TAIL: usize = 400;
    let total = split_line_count(text);
    let head_count = HEAD.min(total);
    let tail_start = head_count.max(total.saturating_sub(TAIL));
    if tail_start == head_count {
        return None;
    }
    let body = text.strip_suffix('\n').unwrap_or(text);
    let head_rows: Vec<String> = body
        .split('\n')
        .take(head_count)
        .enumerate()
        .map(|(i, raw)| {
            let line = raw.strip_suffix('\r').unwrap_or(raw);
            let line = if i == 0 { line.strip_prefix('\u{feff}').unwrap_or(line) } else { line };
            render_read_line(i as u64 + 1, line)
        })
        .collect();
    let mut tail_slices: Vec<&str> = body.rsplit('\n').take(total - tail_start).collect();
    tail_slices.reverse();
    let tail_rows: Vec<String> = tail_slices
        .into_iter()
        .enumerate()
        .map(|(k, raw)| {
            let line = raw.strip_suffix('\r').unwrap_or(raw);
            render_read_line((tail_start + k) as u64 + 1, line)
        })
        .collect();
    let kb = ((file_size as f64 / 1024.0).round() as u64).max(1);
    let limit = if file_size > output_max_bytes() as u64 { format_cap_size(output_max_bytes()) } else { "2000 lines".to_owned() };
    let marker = cap_marker(&limit, &format!("{total} lines / {kb} KB"), None, "read located windows with {file_path, offset, limit}");
    let (mut head_take, mut tail_take) = (head_rows.len(), tail_rows.len());
    loop {
        let head_bytes = head_rows[..head_take].iter().map(String::len).sum::<usize>() + head_take.saturating_sub(1);
        let tail_bytes = tail_rows[tail_rows.len() - tail_take..].iter().map(String::len).sum::<usize>() + tail_take.saturating_sub(1);
        let out_len = head_bytes + 1 + marker.len() + 1 + tail_bytes;
        if out_len <= output_max_bytes() || (head_take <= 1 && tail_take <= 1) {
            break;
        }
        if head_take >= tail_take && head_take > 1 {
            head_take = ((head_take as f64 * 0.75).floor() as usize).max(1);
        } else if tail_take > 1 {
            tail_take = ((tail_take as f64 * 0.75).floor() as usize).max(1);
        } else {
            break;
        }
    }
    let out = format!("{}\n{marker}\n{}", head_rows[..head_take].join("\n"), tail_rows[tail_rows.len() - tail_take..].join("\n"));
    let mut shown = Vec::new();
    if head_take > 0 {
        shown.push(LineRange { start: 1, end: Some(head_take as u64) });
    }
    if tail_take > 0 {
        shown.push(LineRange { start: (total - tail_take) as u64 + 1, end: Some(total as u64) });
    }
    Some((out, merge_ranges(&shown), total as u64))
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
    let total = split_line_count(text) as u64;
    let mut c = Collector::new(file_size, offset, limit, max_output, base);
    c.total_lines = Some(total);
    if !text.is_empty() {
        let body = text.strip_suffix('\n').unwrap_or(text);
        for line in body.split('\n') {
            c.push(line.strip_suffix('\r').unwrap_or(line).as_bytes(), None);
            if c.done() {
                break;
            }
        }
    }
    c.finish()
}

pub(super) fn hash_utf16_text(pairs: &[[u8; 2]], little: bool) -> String {
    let mut hasher = Sha256::new();
    let mut buf = [0_u8; 4096];
    let mut used = 0_usize;
    for r in char::decode_utf16(utf16_pair_units(pairs, little)) {
        let c = r.unwrap_or('\u{fffd}');
        if used + 4 > buf.len() {
            hasher.update(&buf[..used]);
            used = 0;
        }
        used += c.encode_utf8(&mut buf[used..]).len();
    }
    if used > 0 {
        hasher.update(&buf[..used]);
    }
    format!("{:x}", hasher.finalize())
}

fn non_utf16_binary_precheck(bytes: &[u8]) -> Option<usize> {
    let head = bytes.len().min(64 * 1024);
    let head_slice = &bytes[..head];
    let has_nul = head_slice.contains(&0) || (bytes.len() > head && bytes.len() > 4096 && bytes[bytes.len() - 4096..].contains(&0));
    if has_nul {
        return None;
    }
    let suspicious_ctrl = head_slice.iter().filter(|&&b| matches!(b, 0x01..=0x08 | 0x0e..=0x1a | 0x1c..=0x1f)).count();
    if head >= 16 && suspicious_ctrl * 10 > head {
        return None;
    }
    Some(suspicious_ctrl)
}

fn is_invalid_utf8_binary(bytes_len: usize, invalid_bytes: usize, suspicious_ctrl: usize) -> bool {
    let head = bytes_len.min(64 * 1024);
    head >= 16 && invalid_bytes * 10 > bytes_len * 3 && suspicious_ctrl * 100 >= head * 2
}

/// The hash of a file's decoded text, as the read state keeps it (`None` for a binary file).
pub(in crate::fs) fn content_hash_of(bytes: &[u8]) -> Option<String> {
    if let Some(little) = utf16_bom(bytes) {
        return Some(hash_utf16_text(bytes[2..].as_chunks::<2>().0, little));
    }
    let suspicious_ctrl = non_utf16_binary_precheck(bytes)?;
    if let Ok(valid) = std::str::from_utf8(bytes) {
        return Some(hash_text(valid));
    }
    let mut hasher = Sha256::new();
    let mut invalid_bytes = 0usize;
    let mut rest = bytes;
    while !rest.is_empty() {
        match std::str::from_utf8(rest) {
            Ok(valid) => {
                hasher.update(valid.as_bytes());
                break;
            }
            Err(err) => {
                let valid_up_to = err.valid_up_to();
                hasher.update(&rest[..valid_up_to]);
                hasher.update("\u{fffd}".as_bytes());
                let bad_len = err.error_len().unwrap_or(rest.len() - valid_up_to);
                invalid_bytes += bad_len;
                rest = &rest[valid_up_to + bad_len..];
            }
        }
    }
    if is_invalid_utf8_binary(bytes.len(), invalid_bytes, suspicious_ctrl) {
        return None;
    }
    Some(format!("{:x}", hasher.finalize()))
}

/// What `read` makes of a file's bytes.
pub(super) enum ReadText {
    Binary,
    Text { text: String, invalid_bytes: usize },
}

/// Non-UTF-16 decode taking ownership so valid UTF-8 avoids copying the buffer.
pub(super) enum OwnedNonUtf16 {
    Binary(Vec<u8>),
    Text { text: String, invalid_bytes: usize },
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

pub(super) fn decode_non_utf16_owned(bytes: Vec<u8>) -> OwnedNonUtf16 {
    let Some(suspicious_ctrl) = non_utf16_binary_precheck(&bytes) else {
        return OwnedNonUtf16::Binary(bytes);
    };
    match String::from_utf8(bytes) {
        Ok(text) => OwnedNonUtf16::Text { text, invalid_bytes: 0 },
        Err(err) => {
            let bytes = err.into_bytes();
            let (text, invalid_bytes) = decode_utf8_counting(&bytes);
            if is_invalid_utf8_binary(bytes.len(), invalid_bytes, suspicious_ctrl) {
                return OwnedNonUtf16::Binary(bytes);
            }
            OwnedNonUtf16::Text { text, invalid_bytes }
        }
    }
}

/// The binary test and the decode of a read (`isBinaryBuffer`, `decodeReadBuffer`): a UTF-16 BOM
/// is text; otherwise a NUL in the first 64 KiB (or in the last 4 KiB of a longer file), or a
/// high density of non-text control bytes (alone or combined with high invalid UTF-8), is binary;
/// text decodes as UTF-8 while counting replaced bytes.
pub(super) fn decode_for_read(bytes: &[u8]) -> ReadText {
    if let Some(little) = utf16_bom(bytes) {
        let pairs = bytes[2..].as_chunks::<2>().0;
        let mut text = String::with_capacity(pairs.len());
        let mut invalid_bytes = 0usize;
        for r in char::decode_utf16(utf16_pair_units(pairs, little)) {
            match r {
                Ok(c) => text.push(c),
                Err(_) => {
                    text.push('\u{fffd}');
                    invalid_bytes += 2;
                }
            }
        }
        return ReadText::Text { text, invalid_bytes };
    }
    let Some(suspicious_ctrl) = non_utf16_binary_precheck(bytes) else {
        return ReadText::Binary;
    };
    let (text, invalid_bytes) = decode_utf8_counting(bytes);
    if is_invalid_utf8_binary(bytes.len(), invalid_bytes, suspicious_ctrl) {
        return ReadText::Binary;
    }
    ReadText::Text { text, invalid_bytes }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_entry(offset: u64, limit: u64, ranged: bool, full: bool, base: u64) -> Entry {
        Entry { path: String::new(), offset, tail: None, limit, ranged, injected: false, full, base }
    }

    fn encode_utf16_units(units: &[u16], little: bool) -> Vec<u8> {
        let mut out = if little { vec![0xff, 0xfe] } else { vec![0xfe, 0xff] };
        for &u in units {
            out.extend_from_slice(&if little { u.to_le_bytes() } else { u.to_be_bytes() });
        }
        out
    }

    fn encode_utf16_str(s: &str, little: bool) -> Vec<u8> {
        let units: Vec<u16> = s.encode_utf16().collect();
        encode_utf16_units(&units, little)
    }

    fn reference_buffered_window(text: &str, e: &Entry, file_size: u64, max: usize) -> (String, WindowFacts) {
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
            if !e.full {
                let over_bytes = file_size > output_max_bytes() as u64;
                if over_bytes || total > 2000 {
                    let rows: Vec<&str> = rendered.split('\n').collect();
                    let head = 1200_usize.min(rows.len());
                    let tail_start = head.max(rows.len().saturating_sub(400));
                    if tail_start > head {
                        let kb = ((file_size as f64 / 1024.0).round() as u64).max(1);
                        let limit_label = if over_bytes { format_cap_size(output_max_bytes()) } else { "2000 lines".to_owned() };
                        let shown = format!("lines {}-{tail_start} of {total} omitted ({kb} KB file)", head + 1);
                        let marker = cap_marker(&limit_label, &shown, Some(head as u64 + 1), "");
                        let kept = [LineRange { start: 1, end: Some(head as u64) }, LineRange { start: tail_start as u64 + 1, end: Some(rows.len() as u64) }];
                        return (
                            format!("{}\n{marker}\n{}", rows[..head].join("\n"), rows[tail_start..].join("\n")),
                            WindowFacts { elided: true, visible: merge_ranges(&kept), ..buffered_facts(total, 0, false) },
                        );
                    }
                }
            }
            if rendered.len() <= max {
                return (rendered, buffered_facts(total, sliced.len() as u64, false));
            }
            let mut slice = byte_prefix(&rendered, max);
            let shown_lines = slice.matches('\n').count() as u64;
            if let Some(at) = slice.rfind('\n')
                && !slice[at + 1..].contains('→')
            {
                slice = &slice[..at];
            }
            let of_file = if file_size > 0 { format!("{} KB file", ((file_size as f64 / 1024.0).round() as u64).max(1)) } else { String::new() };
            let note = if of_file.is_empty() { String::new() } else { format!("{shown_lines} of {total} lines shown ({of_file})") };
            let marker = cap_marker(&format_cap_size(max), &note, Some(offset + shown_lines + base), "");
            return (format!("{slice}\n\n{marker}"), buffered_facts(total, shown_lines, true));
        }
        let (out, footer, shown_lines, capped) = if rendered.len() > max {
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

    fn assert_facts_eq(actual: &WindowFacts, expected: &WindowFacts, label: &str) {
        assert_eq!(actual.line_count, expected.line_count, "{label}: line_count");
        assert_eq!(actual.rendered, expected.rendered, "{label}: rendered");
        assert_eq!(actual.byte_capped, expected.byte_capped, "{label}: byte_capped");
        assert_eq!(actual.elided, expected.elided, "{label}: elided");
        assert_eq!(actual.visible, expected.visible, "{label}: visible");
        assert_eq!(actual.first_emitted, expected.first_emitted, "{label}: first_emitted");
        assert_eq!(actual.last_emitted, expected.last_emitted, "{label}: last_emitted");
    }

    #[test]
    fn utf16_buffered_window_matches_decoded_oracle_across_bom_crlf_surrogates_and_caps() {
        let mut odd_le = encode_utf16_str("", true);
        odd_le.push(0x41);
        let mut odd_be = encode_utf16_str("", false);
        odd_be.push(0x41);

        let exact_2000 = "a".repeat(2_000);
        let over_2001 = format!("{}{}{}", "h".repeat(1_500), "m".repeat(201), "t".repeat(300));
        let astral_1500 = "😀".repeat(1_500);
        let astral_2100 = format!("{}{}{}", "😀".repeat(1_500), "🚀".repeat(300), "🎉".repeat(300));
        let unit_cases: Vec<(&str, Vec<u16>)> = vec![
            ("empty", vec![]),
            ("lf", "\n".encode_utf16().collect()),
            ("crlf", "\r\n".encode_utf16().collect()),
            ("bare_cr", "\r".encode_utf16().collect()),
            ("double_cr", "\r\r".encode_utf16().collect()),
            ("bom_only", "\u{feff}".encode_utf16().collect()),
            ("bom_cr", "\u{feff}\r".encode_utf16().collect()),
            ("bom_lf", "\u{feff}\n".encode_utf16().collect()),
            ("bom_crlf_and_second_bom", "\u{feff}first\r\n\u{feff}second\r\nthird\r".encode_utf16().collect()),
            ("trailing_cr_line", "a\n\r".encode_utf16().collect()),
            ("trailing_blank_line", "a\n\n".encode_utf16().collect()),
            ("internal_cr_and_lf_byte_units", "first\u{010a}\r\nmid\rkeep\u{0a00}\nlast\u{010d}\n".encode_utf16().collect()),
            ("three_short_rows", "aaa\nbbb\nccc\n".encode_utf16().collect()),
            ("high_before_lf", vec![0xD800, 0x000A, 0x0061, 0x000D, 0x000A, 0x0062]),
            ("high_high_low_and_eof_high", vec![0xD800, 0xD83D, 0xDE00, 0x000A, 0xDC00, 0x000A, 0xD800]),
            ("exact_2000_chars", exact_2000.encode_utf16().collect()),
            ("over_2001_chars", over_2001.encode_utf16().collect()),
            ("astral_1500_chars_3000_units", astral_1500.encode_utf16().collect()),
            ("astral_2100_chars", astral_2100.encode_utf16().collect()),
        ];

        let configs = [
            (0, 2, true, false, 1, 64 * 1024),
            (1, 2, true, false, 1, 64 * 1024),
            (50, 5, true, false, 1, 64 * 1024),
            (0, 3, true, false, 1, 1),
            (0, 3, true, false, 1, 7),
            (0, 3, true, false, 1, 15),
            (0, 3, true, false, 1, 16),
            (0, 3, true, true, 0, 12),
            (0, 2000, false, false, 0, 64 * 1024),
            (0, 2000, false, false, 0, 15),
            (0, 2000, false, false, 0, 16),
            (0, 2000, false, true, 0, 15),
        ];

        for little in [true, false] {
            let odd = if little { &odd_le } else { &odd_be };
            let pairs = odd[2..].as_chunks::<2>().0;
            let scan = scan_utf16(pairs, little);
            assert_eq!(scan, Utf16Scan { total: 0, tail_lines: 0, invalid_bytes: 0 });
            let e = test_entry(0, 10, true, false, 1);
            let (out, facts) = buffered_utf16_window(pairs, little, scan.total, &e, odd.len() as u64, 1024);
            assert_eq!(out, "(empty file, 3 bytes)");
            assert_eq!(facts.line_count, 0);

            for (name, units) in &unit_cases {
                let bytes = encode_utf16_units(units, little);
                let pairs = bytes[2..].as_chunks::<2>().0;
                let ReadText::Text { text, invalid_bytes } = decode_for_read(&bytes) else {
                    panic!("UTF-16 must decode as text: {name}");
                };
                let scan = scan_utf16(pairs, little);
                assert_eq!(scan.invalid_bytes, invalid_bytes, "{name} (little={little}): invalid_bytes");
                assert_eq!(scan.tail_lines, text.lines().count() as u64, "{name} (little={little}): tail_lines");
                assert_eq!(hash_utf16_text(pairs, little), hash_text(&text), "{name} (little={little}): hash");
                assert_eq!(content_hash_of(&bytes), Some(hash_text(&text)), "{name} (little={little}): content_hash_of");

                let file_size = bytes.len() as u64;
                for &(offset, limit, ranged, full, base, max) in &configs {
                    let e = test_entry(offset, limit, ranged, full, base);
                    let label = format!("{name} little={little} off={offset} lim={limit} ranged={ranged} full={full} max={max}");
                    let (expected, exp_facts) = reference_buffered_window(&text, &e, file_size, max);
                    let (utf8_out, utf8_facts) = buffered_window(&text, &e, file_size, max);
                    let (utf16_out, utf16_facts) = buffered_utf16_window(pairs, little, scan.total, &e, file_size, max);
                    assert_eq!(utf8_out, expected, "{label}: utf8 out");
                    assert_facts_eq(&utf8_facts, &exp_facts, &format!("{label}: utf8 facts"));
                    assert_eq!(utf16_out, expected, "{label}: utf16 out");
                    assert_facts_eq(&utf16_facts, &exp_facts, &format!("{label}: utf16 facts"));
                }
            }
        }

        // Smart elision (> 2000 lines) and over-bytes boundary (1650 vs 1600 lines) in UTF-16LE/BE.
        let many_2100: String = (1..=2100).map(|i| format!("row{i:04}\r\n")).collect();
        let many_1650: String = (1..=1650).map(|i| format!("line{i:04}-{}\r\n", "x".repeat(20))).collect();
        let many_1600: String = (1..=1600).map(|i| format!("line{i:04}-{}\r\n", "x".repeat(20))).collect();
        for little in [true, false] {
            for (name, src, expect_elided, force_over_bytes) in
                [("2100", &many_2100, true, false), ("1650_over_bytes", &many_1650, true, true), ("1600_over_bytes", &many_1600, false, true)]
            {
                let bytes = encode_utf16_str(src, little);
                let pairs = bytes[2..].as_chunks::<2>().0;
                let scan = scan_utf16(pairs, little);
                let ReadText::Text { text, .. } = decode_for_read(&bytes) else { unreachable!() };
                let e = test_entry(0, 2000, false, false, 0);
                let file_size = if force_over_bytes { (bytes.len() as u64).max(output_max_bytes() as u64 + 1024) } else { bytes.len() as u64 };
                let (expected, exp_facts) = reference_buffered_window(&text, &e, file_size, output_max_bytes());
                let (actual, act_facts) = buffered_utf16_window(pairs, little, scan.total, &e, file_size, output_max_bytes());
                assert_eq!(act_facts.elided, expect_elided, "{name} little={little}");
                assert_eq!(actual, expected, "{name} little={little}");
                assert_facts_eq(&act_facts, &exp_facts, &format!("{name} little={little}"));
            }
        }
    }

    #[test]
    fn buffered_window_and_stream_helpers_preserve_bom_crlf_exact_caps_and_elision() {
        let bom_crlf = "\u{feff}alpha\r\nbeta\r\ngamma\r\n";
        let e = test_entry(0, 2, true, false, 1);
        let (out, facts) = buffered_window(bom_crlf, &e, bom_crlf.len() as u64, 1024);
        assert_eq!(out, "1→alpha\n2→beta\n[lines 1-2 of 3; offset:3 for more]");
        assert_eq!(facts.line_count, 3);
        assert_eq!(facts.rendered, 2);
        assert!(!facts.byte_capped);

        // Multibyte line > 2000 bytes but <= 2000 chars must not be clipped.
        let multibyte_ok = "é".repeat(1_500);
        assert_eq!(clip_line(&multibyte_ok), multibyte_ok);
        let multibyte_over = format!("{}{}{}", "é".repeat(1_500), "à".repeat(201), "ü".repeat(300));
        let clipped = clip_line(&multibyte_over);
        assert!(clipped.starts_with(&"é".repeat(1_500)));
        assert!(clipped.contains("[line truncated: 2001 chars total]"));
        assert!(clipped.ends_with(&"ü".repeat(300)));

        // smart_stream_summary: <= 1600 returns None; > 1600 with wide lines shrinks within cap.
        let short_many: String = (1..=1600).map(|i| format!("r{i}\n")).collect();
        assert!(smart_stream_summary(&short_many, short_many.len() as u64).is_none());

        let mut wide_many = String::from("\u{feff}");
        for i in 1..=2200 {
            let _ = writeln!(wide_many, "row{i:04}-{}\r", "w".repeat(80));
        }
        let (summary, ranges, total) = smart_stream_summary(&wide_many, wide_many.len() as u64).expect("elided summary");
        assert_eq!(total, 2200);
        assert!(summary.len() <= output_max_bytes(), "summary len {} exceeded cap", summary.len());
        assert!(summary.starts_with("1→row0001-"), "BOM must be stripped from row 1: {}", &summary[..40]);
        assert!(!summary.contains('\r'), "CRLF must be stripped");
        assert!(summary.contains("2200→row2200-"), "last row preserved");
        assert_eq!(ranges.len(), 2);
        assert_eq!(ranges[0].start, 1);
        assert_eq!(ranges[1].end, Some(2200));

        // stream_window edge cases without materializing line descriptors.
        let (sw_empty, sw_empty_facts) = stream_window("", 0, 0, 10, 1024, 1);
        assert_eq!(sw_empty, "(empty file, 0 bytes)");
        assert_eq!(sw_empty_facts.line_count, 0);

        let (sw_mid, sw_mid_facts) = stream_window(bom_crlf, bom_crlf.len() as u64, 1, 1, 1024, 1);
        assert_eq!(sw_mid, "2→beta\n[lines 2-2 of 3; offset:3 for more]");
        assert_eq!(sw_mid_facts.line_count, 3);
        assert_eq!(sw_mid_facts.first_emitted, 2);
        assert_eq!(sw_mid_facts.last_emitted, 2);

        let trailing_cr = "a\n\r";
        let (sw_cr, sw_cr_facts) = stream_window(trailing_cr, trailing_cr.len() as u64, 0, 5, 1024, 1);
        assert_eq!(sw_cr, "1→a\n2→");
        assert_eq!(sw_cr_facts.line_count, 2);
    }

    #[test]
    fn streaming_content_hash_and_owned_decode_match_reference_decode() {
        let mut nul_tail = vec![b'a'; 70 * 1024];
        nul_tail[70 * 1024 - 10] = 0;

        let mut high_ctrl = vec![b'a'; 64];
        for b in high_ctrl.iter_mut().take(10) {
            *b = 0x01;
        }

        let mut mixed_binary = Vec::new();
        for i in 0..64u8 {
            mixed_binary.push(if i % 4 == 0 { (i % 7) + 1 } else { 0x80 + (i % 120) });
        }

        let cases: Vec<(&str, Vec<u8>)> = vec![
            ("empty", Vec::new()),
            ("valid_utf8_bom", "\u{feff}hello 한글\r\n".as_bytes().to_vec()),
            ("cp949_lossy", b"\xc7\xd1\xb1\xdb \xc5\xd7\xbd\xba\xc6\xae\n".to_vec()),
            ("truncated_utf8_eof", vec![b'a', 0xe2, 0x82]),
            ("nul_head", b"abc\0def".to_vec()),
            ("nul_tail", nul_tail),
            ("high_ctrl", high_ctrl),
            ("mixed_binary", mixed_binary),
        ];

        for (name, bytes) in cases {
            let expected_hash = match decode_for_read(&bytes) {
                ReadText::Text { text, .. } => Some(hash_text(&text)),
                ReadText::Binary => None,
            };
            assert_eq!(content_hash_of(&bytes), expected_hash, "{name}: content_hash_of");

            match (decode_for_read(&bytes), decode_non_utf16_owned(bytes.clone())) {
                (ReadText::Binary, OwnedNonUtf16::Binary(returned)) => assert_eq!(returned, bytes, "{name}: binary bytes preserved"),
                (ReadText::Text { text: exp, invalid_bytes: exp_inv }, OwnedNonUtf16::Text { text, invalid_bytes }) => {
                    assert_eq!(text, exp, "{name}: text");
                    assert_eq!(invalid_bytes, exp_inv, "{name}: invalid_bytes");
                }
                _ => panic!("{name}: decode_non_utf16_owned disagreed with decode_for_read"),
            }
        }
    }
}
