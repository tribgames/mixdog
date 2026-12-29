//! One output stream of a job held in memory (`Stream`) with its read cursor, and the reads that turn its unread
//! range into delivered text.

use super::*;

/// Bytes kept in memory per stream: only what the tool shows (`FULL_READ_BYTES` plus code-page realignment margin,
/// `FINISHED_KEEP`). Full output is already spilled to disk by `spill::LogWriter`, and readers beyond this window read
/// from the spill logs.
pub(super) const MEMORY_CAP: usize = FINISHED_KEEP;
/// Bytes past `MEMORY_CAP` a stream lets its buffer's dead front reach before moving the live bytes down, so a stream at
/// the cap moves `MEMORY_CAP` once per this much output instead of once per chunk.
pub(super) const COMPACT_SLACK: usize = MEMORY_CAP / 4;
/// What a finished background job keeps in memory of each stream: every read of a finished job is its unread range (whose
/// head the cursor keeps as memory drops it, `Stream::keep_dropped`), at most `FULL_READ_BYTES` read whole, or edges of
/// `EDGE_READ_BYTES`; the rest is in the stream's log. The margin covers the code-page realignment of a replay's start.
pub(super) const FINISHED_KEEP: usize = 2 * FULL_READ_BYTES;

/// An unseen range up to this size is read whole; a longer one only at its two ends.
pub(super) const FULL_READ_BYTES: usize = 64 * 1024;
pub(super) const EDGE_READ_BYTES: usize = 16 * 1024;

pub(super) struct Cursor {
    pub(super) offset: u64,
    /// Decodes the stream in its code page; holds the bytes of a character a read cut.
    decoder: ShellStreamDecoder,
    pub(super) sniffer: Sniffer,
    /// The sniffer's firm decision was handed to the decoder.
    committed: bool,
    /// The introducer of an escape sequence cut by the end of the last read.
    pub(super) ansi: String,
    pub(super) fold: CarriageReturnFolder,
    /// The stream's failure lines before `offset`.
    pub(super) failures: usize,
    /// The newlines before `offset`.
    pub(super) lines: usize,
    /// What memory dropped of the unread range from `offset` (`Stream::keep_dropped`).
    pub(super) dropped: Option<Dropped>,
}

impl Cursor {
    pub(super) fn new(oem: Option<Label>) -> Self {
        Self {
            offset: 0,
            failures: 0,
            lines: 0,
            decoder: ShellStreamDecoder::new(oem, None),
            sniffer: Sniffer::new(oem),
            committed: false,
            ansi: String::new(),
            fold: CarriageReturnFolder::default(),
            dropped: None,
        }
    }
}

/// What a read from an offset memory no longer holds needs of the dropped bytes, which Node's `readRange` reads from the
/// log: the newlines before the offset and up to `EDGE_READ_BYTES` from it.
pub(super) struct Dropped {
    pub(super) lines_before: usize,
    pub(super) head: Vec<u8>,
}

/// Keeps what `cursor` needs of the bytes `dropped` (from absolute `from`, behind `lines` newlines) memory lets go of.
fn keep_unread(cursor: &mut Cursor, lines: usize, from: u64, dropped: &[u8]) {
    let offset = cursor.offset;
    if offset < from + dropped.len() as u64 {
        let kept = cursor
            .dropped
            .get_or_insert_with(|| Dropped { lines_before: lines + count_newlines(&dropped[..offset.saturating_sub(from) as usize]), head: Vec::new() });
        keep_head(&mut kept.head, offset, from, dropped);
    }
}

/// Spans in order, those that touch joined.
fn joined(mut spans: Gaps) -> Gaps {
    spans.sort_unstable();
    let mut out = Gaps::new();
    for (first, last) in spans {
        match out.last_mut() {
            Some(before) if first <= before.1 + 1 => before.1 = before.1.max(last),
            _ => out.push((first, last)),
        }
    }
    out
}

/// Appends to `head`, the bytes kept from absolute `at`, those of `dropped` (from absolute `from`) within
/// `EDGE_READ_BYTES` of `at`.
fn keep_head(head: &mut Vec<u8>, at: u64, from: u64, dropped: &[u8]) {
    let start = (at + head.len() as u64).max(from);
    let end = (at + EDGE_READ_BYTES as u64).min(from + dropped.len() as u64);
    if start < end {
        head.extend_from_slice(&dropped[(start - from) as usize..(end - from) as usize]);
    }
}

pub(super) struct Stream {
    pub(super) oem: Option<Label>,
    /// The stream's bytes from `base` are `buf[dead..]`; the front is dropped bytes not yet moved out (`COMPACT_SLACK`).
    pub(super) buf: Vec<u8>,
    pub(super) dead: usize,
    /// Absolute offset of `bytes()[0]`.
    pub(super) base: u64,
    /// Whether live trimming ever dropped bytes before `base` (preserved after post-finish release).
    pub(super) spilled: bool,
    pub(super) cursor: Cursor,
    /// Where a replay the owner was given got to when that is past `cursor`: a read goes on from `cursor`, the end from here.
    told: Option<Cursor>,
    /// The log lines (1-based, in order) the owner's results passed over and did not carry whole.
    pub(super) owed: Gaps,
    /// Newlines in the bytes before `base`.
    pub(super) dropped_lines: usize,
    /// The stream's first `EDGE_READ_BYTES`, the head of a read from its start once memory dropped them.
    pub(super) first: Vec<u8>,
    /// The offset of the stream's first non-ASCII byte and up to `WINDOW_CAP` bytes from it: the window its encoding is
    /// decided on, which `FileEncodingSniffer` reads from the log whatever memory dropped. Kept only with an OEM page.
    pub(super) window: Option<(u64, Vec<u8>)>,
    /// Whether any non-whitespace output has ever arrived on this stream, tracked before truncation.
    pub(super) has_non_whitespace: bool,
    /// The lines that decide the outcome, kept as they pass, whatever memory drops.
    pub(super) outcomes: OutcomeScan,
    /// Stateful decoder carried across chunks while scanning for the first non-whitespace character.
    ws_decoder: Option<ShellStreamDecoder>,
}

impl Stream {
    pub(super) fn new(oem: Option<Label>) -> Self {
        Self {
            oem,
            buf: Vec::new(),
            dead: 0,
            base: 0,
            spilled: false,
            cursor: Cursor::new(oem),
            told: None,
            owed: Gaps::new(),
            dropped_lines: 0,
            first: Vec::new(),
            window: None,
            has_non_whitespace: false,
            outcomes: OutcomeScan::default(),
            ws_decoder: None,
        }
    }

    /// The bytes memory holds, from `base`.
    pub(super) fn bytes(&self) -> &[u8] {
        &self.buf[self.dead..]
    }

    pub(super) fn end(&self) -> u64 {
        self.base + self.bytes().len() as u64
    }

    pub(super) fn push(&mut self, bytes: &[u8]) {
        self.scan_non_whitespace(bytes);
        self.extend_window(bytes);
        self.outcomes.push(bytes);
        self.buf.extend_from_slice(bytes);
        self.keep_last(MEMORY_CAP, COMPACT_SLACK);
    }

    /// Incrementally tracks whether any non-whitespace character has arrived, carrying multibyte
    /// decoder state across chunk boundaries so split UTF-8 or OEM whitespace is not misdecoded
    /// as U+FFFD.
    fn scan_non_whitespace(&mut self, bytes: &[u8]) {
        if self.has_non_whitespace || bytes.is_empty() {
            return;
        }
        let rest = if self.ws_decoder.is_none() {
            let mut non_ascii = None;
            for (i, &b) in bytes.iter().enumerate() {
                if b >= 0x80 {
                    non_ascii = Some(i);
                    break;
                }
                if !matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0B | 0x0C) {
                    self.has_non_whitespace = true;
                    return;
                }
            }
            let Some(at) = non_ascii else {
                return;
            };
            &bytes[at..]
        } else {
            bytes
        };
        let decoder = self.ws_decoder.get_or_insert_with(|| ShellStreamDecoder::new(self.oem, None));
        let text = decoder.write(rest);
        if !mixdog_js::js_trim(&text).is_empty() {
            self.has_non_whitespace = true;
            self.ws_decoder = None;
        }
    }

    pub(super) fn finish_ws(&mut self) {
        if self.has_non_whitespace {
            self.ws_decoder = None;
            return;
        }
        if let Some(mut decoder) = self.ws_decoder.take() {
            let tail = decoder.end();
            if !mixdog_js::js_trim(&tail).is_empty() {
                self.has_non_whitespace = true;
            }
        }
    }

    /// Drops all but the last `keep` bytes from memory. The dropped bytes stay as a dead front until it passes `slack`,
    /// then the live bytes move down once, so overflow costs O(chunk) amortized instead of a `MEMORY_CAP` move per chunk.
    fn keep_last(&mut self, keep: usize, slack: usize) {
        let live = self.bytes().len();
        if live > keep {
            let drop = live - keep;
            self.keep_dropped(drop);
            self.dead += drop;
            self.base += drop as u64;
            self.spilled = true;
        }
        if self.dead > slack {
            self.buf.drain(..self.dead);
            self.dead = 0;
        }
    }

    /// A finished job's stream: only what a later read can need stays in memory (`FINISHED_KEEP`), the allocation shrunk.
    pub(super) fn trim_finished(&mut self) {
        self.finish_ws();
        self.keep_last(FINISHED_KEEP, 0);
        self.buf.shrink_to_fit();
        self.first.shrink_to_fit();
        if let Some((_, window)) = &mut self.window {
            window.shrink_to_fit();
        }
    }

    /// Releases raw stream buffers for a finished detached job once its terminal completion and
    /// tail replay views have been captured; total length, spill status, whitespace flag, and
    /// terminal cursor offset remain intact.
    pub(super) fn release_detached_finished(&mut self) {
        self.finish_ws();
        let end = self.end();
        self.dropped_lines += count_newlines(self.bytes());
        self.base = end;
        self.buf = Vec::new();
        self.dead = 0;
        self.first = Vec::new();
        self.window = None;
        self.outcomes = OutcomeScan::default();
        self.cursor = Cursor { offset: end, ..Cursor::new(self.oem) };
        self.told = None;
        self.owed = Gaps::new();
    }

    /// The owner's conversation may no longer hold what its results carried: the next read starts at the first byte.
    pub(super) fn forget_given(&mut self) {
        let dropped = (self.base > 0).then(|| Dropped { lines_before: 0, head: self.first.clone() });
        self.cursor = Cursor { dropped, ..Cursor::new(self.oem) };
        self.told = None;
        self.owed = Gaps::new();
    }

    /// The end reads on from what any result carried, a replay's too.
    pub(super) fn go_on_from_told(&mut self) {
        if let Some(told) = self.told.take().filter(|told| told.offset > self.cursor.offset) {
            self.cursor = told;
        }
    }

    /// A result carried the lines of `shown` but `gaps`; the lines after `seen` were in none before.
    pub(super) fn note_carried(&mut self, seen: usize, shown: &Shown, gaps: &Gaps) {
        let mut owed = Gaps::new();
        let whole_from = shown.first + usize::from(shown.starts_inside);
        for &(first, last) in &self.owed {
            if first < whole_from {
                owed.push((first, last.min(whole_from - 1)));
            }
            if last > shown.last {
                owed.push((first.max(shown.last + 1), last));
            }
        }
        let skipped_to = if shown.skips { whole_from - 1 } else { shown.first - 1 };
        if seen < skipped_to {
            owed.push((seen + 1, skipped_to));
        }
        for &(from, to) in gaps {
            for &(first, last) in self.owed.iter().chain([&(seen + 1, shown.last)]) {
                owed.push((from.max(first), to.min(last)));
            }
        }
        owed.retain(|(first, last)| first <= last);
        self.owed = joined(owed);
    }

    /// The owed lines' text, one after another; `None` when memory no longer holds one of them whole.
    pub(super) fn owed_text(&self) -> Option<String> {
        let bytes = self.bytes();
        let starts: Vec<usize> = [0].into_iter().chain(bytes.iter().enumerate().filter(|(_, b)| **b == b'\n').map(|(at, _)| at + 1)).collect();
        // Memory may start inside its first line.
        let first_whole = self.dropped_lines + 1 + usize::from(self.base > 0);
        let label = self.probe(&mut Sniffer::new(self.oem), true);
        let mut text = String::new();
        for &(first, last) in &self.owed {
            if first < first_whole {
                return None;
            }
            let at = |line: usize| starts.get(line - self.dropped_lines - 1).copied().unwrap_or(bytes.len());
            let mut decoder = ShellStreamDecoder::new(self.oem, label);
            let span = decoder.write(&bytes[at(first)..at(last + 1)]) + &decoder.end();
            text.push_str(&prepare_shell_text(&span, &mut CarriageReturnFolder::default()));
            if !text.ends_with('\n') {
                text.push('\n');
            }
        }
        Some(escape_harness_tags(&text))
    }

    /// The owed lines by their numbers; how far they reach once they are many.
    pub(super) fn owed_lines(&self) -> Option<String> {
        const NAMED: usize = 8;
        let (first, last) = (self.owed.first()?.0, self.owed.last()?.1);
        Some(match self.owed.len() {
            ..=NAMED => self.owed.iter().map(|&(first, last)| line_range(first, last)).collect::<Vec<_>>().join(", "),
            _ => format!("parts of {}", line_range(first, last)),
        })
    }

    #[cfg(test)]
    pub(super) fn retained_bytes(&self) -> usize {
        self.buf.capacity()
            + self.first.capacity()
            + self.outcomes.retained_bytes()
            + self.window.as_ref().map_or(0, |(_, w)| w.capacity())
            + self.cursor.ansi.capacity()
            + [Some(&self.cursor), self.told.as_ref()].into_iter().flatten().filter_map(|c| c.dropped.as_ref()).map(|d| d.head.capacity()).sum::<usize>()
    }
}

pub(super) fn recover_stream_from_log(lane: &mixdog_rt::InLane<InteractiveIo>, path: &Path, oem: Option<Label>, cancel: &CancellationToken) -> Stream {
    use std::io::Read;

    let mut stream = Stream::new(oem);
    let Ok(mut file) = mixdog_fsio::File::open(lane, path) else {
        return stream;
    };
    let mut chunk = [0u8; 64 * 1024];
    loop {
        if cancel.is_cancelled() {
            return Stream::new(oem);
        }
        match file.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => stream.push(&chunk[..n]),
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return Stream::new(oem),
        }
    }
    stream.trim_finished();
    stream.cursor = Cursor::new(oem);
    stream
}

impl Stream {
    /// Extends the encoding window with `bytes`, about to be appended.
    fn extend_window(&mut self, bytes: &[u8]) {
        if self.oem.is_none() {
            return;
        }
        let end = self.end();
        if let Some((_, window)) = &mut self.window {
            let room = WINDOW_CAP - window.len();
            window.extend_from_slice(&bytes[..bytes.len().min(room)]);
        } else if let Some(at) = bytes.iter().position(|b| *b >= 0x80) {
            self.window = Some((end + at as u64, bytes[at..bytes.len().min(at + WINDOW_CAP)].to_vec()));
        }
    }

    /// Keeps what a read from before `base` needs of the first `len` bytes, about to leave memory: their newlines, the
    /// stream's head and the head of each cursor's unread range.
    fn keep_dropped(&mut self, len: usize) {
        let (from, dropped) = (self.base, &self.buf[self.dead..self.dead + len]);
        keep_head(&mut self.first, 0, from, dropped);
        for cursor in [Some(&mut self.cursor), self.told.as_mut()].into_iter().flatten() {
            keep_unread(cursor, self.dropped_lines, from, dropped);
        }
        self.dropped_lines += count_newlines(dropped);
    }

    pub(super) fn slice(&self, from: u64, to: u64) -> &[u8] {
        let from = from.max(self.base);
        let to = to.max(from);
        &self.bytes()[(from - self.base) as usize..(to - self.base) as usize]
    }

    /// Newlines before `at`, which memory holds.
    pub(super) fn lines_before(&self, at: u64) -> usize {
        self.dropped_lines + count_newlines(self.slice(self.base, at))
    }

    /// Newlines before `start`, those memory dropped counted from what `dropped` kept.
    fn line_base(&self, start: u64, dropped: Option<&Dropped>) -> usize {
        match dropped {
            Some(kept) if start < self.base => kept.lines_before,
            _ if start == 0 => 0,
            _ => self.lines_before(start.max(self.base)),
        }
    }

    /// The failure lines that end before `at`, which memory holds, the line `at` divides not counted.
    fn failures_before(&self, at: u64) -> usize {
        if at == 0 {
            return 0;
        }
        let line = self.slice(self.base, at).iter().rposition(|b| *b == b'\n').map_or(self.base, |nl| self.base + nl as u64 + 1);
        self.outcomes.failures.saturating_sub(failures_in(self.slice(line, self.end())))
    }

    /// The kept outcome lines after the first `base` lines, as they are shown.
    fn outcomes_after(&self, base: usize, label: Option<Label>) -> Vec<Candidate<'static>> {
        let shown = |bytes: &[u8]| {
            let mut decoder = ShellStreamDecoder::new(self.oem, label);
            let text = decoder.write(bytes) + &decoder.end();
            CarriageReturnFolder::default().fold(strip_ansi(&text).trim_end_matches('\r'))
        };
        // The kept end of a long line may start inside a character.
        let whole_from = |end: &[u8]| match label {
            None | Some("utf-8") => end.iter().take(3).take_while(|b| **b & 0xc0 == 0x80).count(),
            Some(_) => end[..end.len() / 2].iter().position(|b| *b < 0x40).unwrap_or(0),
        };
        self.outcomes
            .rows()
            .into_iter()
            .filter(|row| row.line > base)
            .map(|row| Candidate {
                line: row.line,
                text: Cow::Owned(shown(&row.bytes)),
                rest: row.end.as_ref().map(|(end, line_bytes)| LineRest { end: shown(&end[whole_from(end)..]), line_bytes: *line_bytes }),
                kind: row.kind,
            })
            .collect()
    }

    /// Up to `EDGE_READ_BYTES` from `start`; those memory dropped are what `dropped` kept of them.
    pub(super) fn head(&self, start: u64, dropped: Option<&Dropped>) -> Vec<u8> {
        let end = start + EDGE_READ_BYTES as u64;
        match dropped {
            Some(kept) if start < self.base => [kept.head.as_slice(), self.slice(self.base, end)].concat(),
            None if start == 0 && 0 < self.base => [self.first.as_slice(), self.slice(self.base, end)].concat(),
            _ => self.slice(start, end).to_vec(),
        }
    }

    /// Newlines in `[start, end)` (`countNewlinesInRange`); those before `base` are counted from what `dropped` kept.
    pub(super) fn newlines(&self, start: u64, end: u64, dropped: Option<&Dropped>) -> usize {
        match dropped {
            Some(kept) if start < self.base => self.dropped_lines.saturating_sub(kept.lines_before) + count_newlines(self.slice(self.base, end)),
            None if start == 0 && 0 < self.base => self.dropped_lines + count_newlines(self.slice(self.base, end)),
            _ => count_newlines(self.slice(start, end)),
        }
    }

    /// The stream's encoding as `sniffer` decides it on the window (`FileEncodingSniffer.probe`).
    pub(super) fn probe(&self, sniffer: &mut Sniffer, final_: bool) -> Option<Label> {
        match &self.window {
            Some((at, window)) => sniffer.probe(window, *at, final_),
            None => sniffer.probe(&[], self.end(), final_),
        }
    }
}

/// Foreground delivery can borrow UTF-8 capture bytes, or use bounded edges for a spilled stream.
pub(in crate::exec) struct ForegroundStream<'a> {
    pub(super) stream: &'a Stream,
    pub log: &'a Path,
}

impl ForegroundStream<'_> {
    /// The text of the retained bytes (the same tail that diagnostics have always inspected).
    pub fn capture(&self) -> Cow<'_, str> {
        let bytes = self.stream.bytes();
        if self.stream.oem.is_none() {
            return String::from_utf8_lossy(bytes);
        }
        match std::str::from_utf8(bytes) {
            Ok(text) => Cow::Borrowed(text.strip_prefix('\u{feff}').unwrap_or(text)),
            Err(_) => Cow::Owned(decode_shell_bytes(bytes, self.stream.oem)),
        }
    }

    /// Whether any non-whitespace output ever arrived on this stream, even if earlier output was
    /// dropped past `FINISHED_KEEP`.
    pub fn has_non_whitespace(&self) -> bool {
        if self.stream.base == 0 { !mixdog_js::js_trim(&self.capture()).is_empty() } else { self.stream.has_non_whitespace }
    }

    /// `stderr`: the stream is delivered as stderr ([`read_range`]).
    pub fn spilled_piece(&self, stderr: bool) -> Option<Piece<'static>> {
        let stream = self.stream;
        (stream.base > 0).then(|| {
            let mut cursor = Cursor { dropped: Some(Dropped { lines_before: 0, head: stream.first.clone() }), ..Cursor::new(stream.oem) };
            let label = stream.probe(&mut cursor.sniffer, true);
            if let Some(label) = label {
                cursor.decoder.force(label);
            }
            read_range(stream, &mut cursor, 0, stream.end(), true, label, &shown_path(self.log), stderr).piece
        })
    }
}

pub(super) struct Range {
    pub(super) piece: Piece<'static>,
    pub(super) bytes: usize,
    pub(super) lines: usize,
    pub(super) text: String,
}

/// The log lines (1-based) a read covered.
pub(super) struct Shown {
    first: usize,
    last: usize,
    /// It starts after the first of them does.
    starts_inside: bool,
    /// It starts after the end of what was given before.
    skips: bool,
}

/// One stream's read: its section when there is one, the range it covered, and what [`Stream::note_carried`] needs once the
/// section is cut to its share.
pub(super) struct StreamRead {
    pub(super) section: Option<(String, Piece<'static>)>,
    pub(super) range: Range,
    pub(super) seen: usize,
    pub(super) shown: Shown,
}

pub(super) fn pending_ansi_start(value: &str) -> Option<usize> {
    for (at, c) in value.char_indices() {
        if c != '\u{1b}' {
            continue;
        }
        let rest = &value[at + 1..];
        let pending = if rest.is_empty() {
            true
        } else if let Some(body) = rest.strip_prefix('[') {
            let mut chars = body.chars().peekable();
            while chars.next_if(|c| ('0'..='?').contains(c)).is_some() {}
            while chars.next_if(|c| (' '..='/').contains(c)).is_some() {}
            chars.peek().is_none()
        } else if let Some(body) = rest.strip_prefix(']') {
            let chars: Vec<char> = body.chars().collect();
            let mut ok = true;
            for (i, c) in chars.iter().enumerate() {
                if *c == '\u{7}' || *c == '\u{9c}' || (*c == '\u{1b}' && chars.get(i + 1) == Some(&'\\')) {
                    ok = false;
                    break;
                }
            }
            ok
        } else {
            false
        };
        if pending {
            return Some(at);
        }
    }
    None
}

pub(super) fn pending_ansi_introducer(sequence: &str) -> &'static str {
    if sequence.starts_with("\u{1b}]") {
        if sequence.ends_with('\u{1b}') { "\u{1b}]\u{1b}" } else { "\u{1b}]" }
    } else if sequence.starts_with("\u{1b}[") {
        "\u{1b}["
    } else {
        "\u{1b}"
    }
}

fn visible_text(cursor: &mut Cursor, text: &str) -> String {
    let value = format!("{}{text}", cursor.ansi);
    cursor.ansi.clear();
    match pending_ansi_start(&value) {
        None => strip_ansi(&value),
        Some(at) => {
            cursor.ansi = pending_ansi_introducer(&value[at..]).to_owned();
            strip_ansi(&value[..at])
        }
    }
}

pub(super) fn decode_visible(cursor: &mut Cursor, bytes: &[u8], flush: bool) -> String {
    let mut text = cursor.decoder.write(bytes);
    if flush {
        text.push_str(&cursor.decoder.end());
    }
    let visible = visible_text(cursor, &text);
    prepare_shell_text(&visible, &mut cursor.fold)
}

pub(super) fn aligned(stream: &Stream, at: u64, label: Option<Label>) -> u64 {
    aligned_offset(stream.bytes(), stream.base, at, label.unwrap_or("utf-8"))
}

/// The unread part of one stream as a labelled section (none when it is empty), with the range it covered. A replay reads
/// with a fresh cursor and leaves the stream's own where it was; otherwise the stream's cursor is taken out for the read
/// and put back moved.
pub(super) fn read_stream(name: &str, stream: &mut Stream, log: &Path, options: &ReadOptions) -> StreamRead {
    let replay = options.tail;
    let seen = [Some(&stream.cursor), stream.told.as_ref()].into_iter().flatten().map(|cursor| cursor.lines).max().unwrap_or(0);
    let path = shown_path(log);
    let mut cursor = if replay { Cursor::new(stream.oem) } else { std::mem::replace(&mut stream.cursor, Cursor::new(stream.oem)) };
    let size = stream.end();
    let label = stream.probe(&mut cursor.sniffer, options.terminal);
    if let Some(label) = label
        && !cursor.committed
    {
        cursor.committed = true;
        cursor.decoder.force(label);
    }
    let read_end = if label.is_some() { size } else { cursor.sniffer.safe_end(size) };
    let mut start = cursor.offset;
    let mut earlier = String::new();
    if replay && read_end - start > FULL_READ_BYTES as u64 {
        start = aligned(stream, read_end - FULL_READ_BYTES as u64, label).min(read_end);
        earlier = earlier_output(stream.lines_before(start), start as usize, stream.failures_before(start), stream.outcomes_after(0, label), &path);
        cursor.decoder = ShellStreamDecoder::new(stream.oem, label);
    }
    let flush = options.terminal && read_end == size;
    let ends_inside = read_end > stream.base && stream.slice(read_end - 1, read_end) != b"\n";
    let lines = stream.lines_before(read_end);
    let given = [Some(&stream.cursor), stream.told.as_ref()].into_iter().flatten().map(|cursor| cursor.offset).max().unwrap_or(0).max(cursor.offset);
    let shown = Shown {
        first: stream.line_base(start, cursor.dropped.as_ref()) + 1,
        last: lines + usize::from(ends_inside),
        starts_inside: start > 0 && (start <= stream.base || stream.slice(start - 1, start) != b"\n"),
        skips: start > given,
    };
    let mut range = read_range(stream, &mut cursor, start, read_end, flush, label, &path, name == "stderr");
    cursor.offset = read_end;
    cursor.failures = stream.failures_before(read_end);
    cursor.lines = lines;
    cursor.dropped = None;
    if !replay {
        stream.cursor = cursor;
    } else if options.call.is_some() && stream.told.as_ref().is_none_or(|told| told.offset < read_end) {
        stream.told = Some(cursor);
    }
    let piece = std::mem::replace(&mut range.piece, Piece::empty());
    let section = (!piece.is_empty()).then(|| (format!("[{name}]\n{earlier}"), piece));
    StreamRead { section, range, seen, shown }
}

/// `readRange`: `[start, end)` of `stream`, read with `cursor`. Of a range that starts before memory's `base`, the head
/// and the newlines before `base` come from what the cursor kept as memory dropped them. A `stderr` range shows its
/// line-ending warnings folded, and its digest text is folded the same way.
#[allow(clippy::too_many_arguments, reason = "One read's stream, cursor, bounds and delivery shape stay explicit.")]
pub(super) fn read_range(stream: &Stream, cursor: &mut Cursor, start: u64, end: u64, flush: bool, label: Option<Label>, path: &str, stderr: bool) -> Range {
    let digest_text = |text: String| if stderr { collapse_line_ending_warnings(Cow::Owned(text)).into_owned() } else { text };
    let total = (end - start) as usize;
    let base = stream.line_base(start, cursor.dropped.as_ref());
    if total <= FULL_READ_BYTES {
        let text = decode_visible(cursor, stream.slice(start, end), flush);
        let redraws = std::mem::take(&mut cursor.fold.redraws);
        return Range { piece: text_piece(&text, base, redraws, path, stderr), bytes: total, lines: count_newlines(&text), text: digest_text(text) };
    }
    let head_bytes = stream.head(start, cursor.dropped.as_ref());
    let head_text = decode_visible(cursor, &head_bytes, false);
    let tail_start = aligned(stream, end - EDGE_READ_BYTES as u64, label);
    cursor.decoder = ShellStreamDecoder::new(stream.oem, label);
    cursor.ansi.clear();
    cursor.fold = CarriageReturnFolder::default();
    let tail_text = decode_visible(cursor, stream.slice(tail_start, end), flush);
    let lines = stream.newlines(start, end, cursor.dropped.as_ref());
    cursor.fold.redraws = 0;
    let edges = Edges {
        head: head_text,
        tail: tail_text.clone(),
        total_bytes: total,
        total_lines: lines,
        base,
        outcomes: stream.outcomes_after(base, label),
        failures: stream.failures_before(end).saturating_sub(cursor.failures),
    };
    Range { piece: edges_piece(edges, path, stderr), bytes: total, lines, text: digest_text(tail_text) }
}
