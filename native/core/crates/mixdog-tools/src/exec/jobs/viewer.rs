//! The visible combined output of a job for the live viewer (`ViewerLog`), and its rebuild from the logs of a job a
//! runtime that is gone ran.

use super::*;

/// Visible UTF-8 bytes kept in memory for the live job output viewer; older head lines drop on line boundaries.
pub(super) const VIEWER_MEMORY_CAP: usize = 512 * 1024;
pub(super) const VIEWER_COMPACT_SLACK: usize = 64 * 1024;

pub(super) struct RecoveredViewerLog {
    pub(super) viewer: ViewerLog,
    pub(super) bytes_read: u64,
}

fn read_log_tail(
    lane: &mixdog_rt::InLane<InteractiveIo>,
    path: &Path,
    budget: usize,
    oem: Option<Label>,
    cancel: &CancellationToken,
) -> Option<(Vec<u8>, u64, u64)> {
    use std::io::Read;
    use std::io::Seek;
    use std::io::SeekFrom;

    let Ok(mut file) = mixdog_fsio::File::open(lane, path) else {
        return Some((Vec::new(), 0, 0));
    };
    let file_len = file.metadata(lane).map_or(0, |m| m.len());
    if file_len == 0 {
        return Some((Vec::new(), 0, 0));
    }
    if budget == 0 {
        return Some((Vec::new(), file_len, 0));
    }
    let to_read = file_len.min(budget as u64) as usize;
    let start = file_len - to_read as u64;
    if start > 0 && file.seek(SeekFrom::Start(start)).is_err() {
        return Some((Vec::new(), file_len, 0));
    }
    let mut raw = Vec::with_capacity(to_read);
    let mut chunk = [0u8; 64 * 1024];
    let mut bytes_read = 0u64;
    while raw.len() < to_read {
        if cancel.is_cancelled() {
            return None;
        }
        let want = (to_read - raw.len()).min(chunk.len());
        match file.read(&mut chunk[..want]) {
            Ok(0) => break,
            Ok(n) => {
                raw.extend_from_slice(&chunk[..n]);
                bytes_read += n as u64;
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    let mut skipped = start;
    if start > 0 && !raw.is_empty() {
        // Seeking into the middle of a log can cut a line, ANSI sequence, or multibyte character.
        // Drop through the first newline when another line follows (0x0A is never a multibyte trail byte).
        let mut drop_len = 0usize;
        if let Some(nl) = raw.iter().position(|&b| b == b'\n')
            && nl + 1 < raw.len()
        {
            drop_len = nl + 1;
        }
        if drop_len == 0 && oem.is_none() {
            while drop_len < 3 && drop_len < raw.len() && (raw[drop_len] & 0xc0) == 0x80 {
                drop_len += 1;
            }
        }
        if drop_len > 0 {
            raw.drain(..drop_len);
            skipped += drop_len as u64;
        }
    }
    Some((raw, skipped, bytes_read))
}

pub(super) fn recover_viewer_from_logs(
    lane: &mixdog_rt::InLane<InteractiveIo>,
    paths: &[PathBuf; 2],
    oem: Option<Label>,
    cancel: &CancellationToken,
) -> Option<RecoveredViewerLog> {
    let stdout_len = mixdog_fsio::metadata(lane, &paths[0]).map_or(0, |m| m.len());
    let stderr_len = mixdog_fsio::metadata(lane, &paths[1]).map_or(0, |m| m.len());

    if stdout_len.saturating_add(stderr_len) <= VIEWER_MEMORY_CAP as u64 {
        let mut viewer = ViewerLog::new_recovered(oem);
        let mut bytes_read = 0u64;
        for (index, path) in paths.iter().enumerate() {
            let (raw, _, read) = read_log_tail(lane, path, VIEWER_MEMORY_CAP, oem, cancel)?;
            bytes_read += read;
            viewer.push(index, &raw);
        }
        viewer.finish();
        return Some(RecoveredViewerLog { viewer, bytes_read });
    }

    // stderr comes last in the recovered view, so read its bounded tail first and read only the
    // stdout tail that can still fit in the remaining cap.
    let (stderr_raw, stderr_skipped, stderr_read) = read_log_tail(lane, &paths[1], VIEWER_MEMORY_CAP, oem, cancel)?;
    let mut bytes_read = stderr_read;
    let mut stderr_viewer = ViewerLog::new_recovered(oem);
    stderr_viewer.push(1, &stderr_raw);
    stderr_viewer.finish();
    drop(stderr_raw);

    let stdout_room = VIEWER_MEMORY_CAP.saturating_sub(stderr_viewer.live().len());
    let (stdout_raw, stdout_skipped, stdout_read) =
        if stdout_room > 0 && stdout_len > 0 { read_log_tail(lane, &paths[0], stdout_room, oem, cancel)? } else { (Vec::new(), stdout_len, 0) };
    bytes_read += stdout_read;

    if stdout_raw.is_empty() {
        let skipped = stdout_skipped.saturating_add(stderr_skipped);
        stderr_viewer.stream_base = stderr_viewer.stream_base.saturating_add(skipped);
        stderr_viewer.stream_end = stderr_viewer.stream_base.saturating_add(stderr_viewer.live().len() as u64);
        return Some(RecoveredViewerLog { viewer: stderr_viewer, bytes_read });
    }

    let mut viewer = ViewerLog::new_recovered(oem);
    viewer.push(0, &stdout_raw);
    viewer.end_stream(0);
    if !stderr_viewer.live().is_empty() {
        viewer.append_folded_str(stderr_viewer.live());
    }
    viewer.finish();

    let skipped = stdout_skipped.saturating_add(stderr_skipped).saturating_add(stderr_viewer.stream_base);
    if skipped > 0 {
        viewer.stream_base = viewer.stream_base.saturating_add(skipped);
        viewer.stream_end = viewer.stream_end.saturating_add(skipped);
    }
    Some(RecoveredViewerLog { viewer, bytes_read })
}

/// Visible combined output buffer for the island viewer and live shell call tail.
/// `buf` holds the terminal-folded view (a lone `\r` rewrites the current line in place);
/// while running, `deltas` holds the monotonic incremental stream (`\r` emitted on line rewrites)
/// for caught-up readers. Once finished, `deltas` is dropped so retention keeps one bounded copy.
/// `stream_base`, `delta_base`, `last_rewrite_end`, and `stream_end` all use one monotonic
/// coordinate space (UTF-8 byte offsets of the incremental viewer stream).
pub(super) struct ViewerLog {
    decoders: [ShellStreamDecoder; 2],
    pub(super) ansi: [String; 2],
    pending_cr: [bool; 2],
    pub(super) buf: String,
    pub(super) dead: usize,
    /// Offset in `buf` (`dead <= nl_scanned <= buf.len()`) such that `buf[dead..nl_scanned]` has no `\n`.
    pub(super) nl_scanned: usize,
    folded_base: u64,
    pub(super) stream_base: u64,
    stream_end: u64,
    pub(super) rewrites: VecDeque<(u64, u64)>,
    last_rewrite_end: u64,
    pub(super) deltas: String,
    delta_dead: usize,
    delta_base: u64,
    pub(super) finished: bool,
    pub(super) recovered: bool,
}

impl ViewerLog {
    pub(super) fn new(oem: Option<Label>) -> Self {
        Self {
            decoders: [ShellStreamDecoder::new(oem, None), ShellStreamDecoder::new(oem, None)],
            ansi: [String::new(), String::new()],
            pending_cr: [false, false],
            buf: String::new(),
            dead: 0,
            nl_scanned: 0,
            folded_base: 0,
            stream_base: 0,
            stream_end: 0,
            rewrites: VecDeque::new(),
            last_rewrite_end: 0,
            deltas: String::new(),
            delta_dead: 0,
            delta_base: 0,
            finished: false,
            recovered: false,
        }
    }

    pub(super) fn new_recovered(oem: Option<Label>) -> Self {
        Self { recovered: true, ..Self::new(oem) }
    }

    pub(super) fn live(&self) -> &str {
        &self.buf[self.dead..]
    }

    fn delta_live(&self) -> &str {
        &self.deltas[self.delta_dead..]
    }

    #[cfg(test)]
    pub(super) fn end(&self) -> u64 {
        self.stream_end
    }

    #[cfg(test)]
    pub(super) fn retained_bytes(&self) -> usize {
        self.buf.capacity()
            + self.deltas.capacity()
            + self.ansi[0].capacity()
            + self.ansi[1].capacity()
            + self.rewrites.capacity() * std::mem::size_of::<(u64, u64)>()
    }

    fn push_char(&mut self, c: char) {
        self.buf.push(c);
        self.stream_end += c.len_utf8() as u64;
        if !self.recovered && !self.finished {
            self.deltas.push(c);
        }
    }

    fn rewrite_current_line(&mut self) {
        let keep_len = self.buf[self.nl_scanned..].rfind('\n').map_or(0, |idx| (self.nl_scanned - self.dead) + idx + 1);
        let erased = self.live().len() - keep_len;
        self.buf.truncate(self.dead + keep_len);
        self.nl_scanned = self.nl_scanned.min(self.buf.len());
        self.stream_end += 1;
        self.last_rewrite_end = self.stream_end;
        let line_folded_pos = self.folded_base + keep_len as u64;
        let extra = erased as u64 + 1;
        if let Some(last) = self.rewrites.back_mut()
            && last.0 == line_folded_pos
        {
            last.1 += extra;
        } else {
            self.rewrites.push_back((line_folded_pos, extra));
        }
        if !self.recovered && !self.finished {
            self.deltas.push('\r');
        }
    }

    fn append_folded_str(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.buf.push_str(text);
        self.stream_end += text.len() as u64;
        self.trim_head(VIEWER_MEMORY_CAP, VIEWER_COMPACT_SLACK);
    }

    fn append_visible(&mut self, index: usize, decoded: &str) {
        if decoded.is_empty() {
            return;
        }
        let value = if self.ansi[index].is_empty() { Cow::Borrowed(decoded) } else { Cow::Owned(format!("{}{decoded}", self.ansi[index])) };
        self.ansi[index].clear();
        let clean = match pending_ansi_start(&value) {
            None => strip_ansi(&value),
            Some(at) => {
                self.ansi[index] = pending_ansi_introducer(&value[at..]).to_owned();
                strip_ansi(&value[..at])
            }
        };
        if clean.is_empty() {
            return;
        }
        for c in clean.chars() {
            if c == '\r' {
                self.pending_cr[index] = true;
                continue;
            }
            if self.pending_cr[index] {
                self.pending_cr[index] = false;
                if c == '\n' {
                    self.push_char('\n');
                    continue;
                }
                self.rewrite_current_line();
            }
            self.push_char(c);
        }
        self.trim_head(VIEWER_MEMORY_CAP, VIEWER_COMPACT_SLACK);
    }

    pub(super) fn push(&mut self, index: usize, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let decoded = self.decoders[index].write(bytes);
        self.append_visible(index, &decoded);
    }

    fn end_stream(&mut self, index: usize) {
        let tail = self.decoders[index].end();
        self.append_visible(index, &tail);
        self.ansi[index] = String::new();
        self.pending_cr[index] = false;
    }

    pub(super) fn finish(&mut self) {
        if self.finished {
            return;
        }
        for index in 0..2 {
            self.end_stream(index);
        }
        self.trim_head(VIEWER_MEMORY_CAP, 0);
        self.deltas = String::new();
        self.delta_dead = 0;
        self.delta_base = self.stream_end;
        self.rewrites = VecDeque::new();
        self.buf.shrink_to_fit();
        self.finished = true;
    }

    /// Finishes this viewer if needed and moves its retained buffer out in O(1), leaving an empty
    /// placeholder behind so a survivor handoff never duplicates up to `VIEWER_MEMORY_CAP`.
    pub(super) fn take_finished(&mut self, oem: Option<Label>) -> Self {
        self.finish();
        std::mem::replace(self, Self::new(oem))
    }

    pub(super) fn trim_head(&mut self, keep: usize, slack: usize) {
        self.trim_folded(keep, slack);
        if !self.recovered && !self.finished {
            self.trim_deltas(keep, slack);
        }
    }

    fn trim_folded(&mut self, keep: usize, slack: usize) {
        let live = &self.buf[self.dead..];
        if live.len() > keep {
            let mut drop_len = live.ceil_char_boundary(live.len() - keep);
            let scan_from = drop_len.max(self.nl_scanned - self.dead);
            let nl_scanned = match live[scan_from..].find('\n').map(|nl| scan_from + nl) {
                Some(nl) if nl + 1 < live.len() => {
                    drop_len = nl + 1;
                    self.dead + drop_len
                }
                Some(nl) => self.dead + nl,
                None => self.buf.len(),
            };
            self.dead += drop_len;
            self.nl_scanned = nl_scanned;
            self.folded_base += drop_len as u64;
            self.stream_base += drop_len as u64;
            while let Some(&(pos, extra)) = self.rewrites.front()
                && pos < self.folded_base
            {
                self.rewrites.pop_front();
                self.stream_base += extra;
            }
        }
        if self.dead > slack {
            self.buf.drain(..self.dead);
            self.nl_scanned = self.nl_scanned.saturating_sub(self.dead);
            self.dead = 0;
        }
    }

    fn trim_deltas(&mut self, keep: usize, slack: usize) {
        let live = &self.deltas[self.delta_dead..];
        if live.len() > keep {
            let drop_len = live.ceil_char_boundary(live.len() - keep);
            self.delta_dead += drop_len;
            self.delta_base += drop_len as u64;
        }
        if self.delta_dead > slack {
            self.deltas.drain(..self.delta_dead);
            self.delta_dead = 0;
        }
    }

    pub(super) fn read_from(&self, requested: u64) -> (String, u64, u64, bool) {
        let end = self.stream_end;
        if self.recovered {
            // Rebuilt logs place all stdout before all stderr, so a resuming reader's live offset
            // no longer applies and must reset to the recovered snapshot.
            let truncated = requested > 0 || self.stream_base > 0;
            return (self.live().to_owned(), self.stream_base, end, truncated);
        }
        if requested == 0 {
            return (self.live().to_owned(), self.stream_base, end, self.stream_base > 0);
        }
        if requested >= end {
            return (String::new(), end, end, false);
        }
        if self.finished {
            let live = self.live();
            let tail_start = self.last_rewrite_end.max(end.saturating_sub(live.len() as u64));
            if requested < tail_start {
                return (live.to_owned(), self.stream_base, end, true);
            }
            let rel = live.ceil_char_boundary(live.len() - (end - requested) as usize);
            let aligned_start = end - (live.len() - rel) as u64;
            return (live[rel..].to_owned(), aligned_start, end, false);
        }
        if requested < self.delta_base {
            return (self.live().to_owned(), self.stream_base, end, true);
        }
        let delta = self.delta_live();
        let rel = delta.ceil_char_boundary((requested - self.delta_base) as usize);
        let aligned_start = self.delta_base + rel as u64;
        (delta[rel..].to_owned(), aligned_start, end, false)
    }

    pub(super) fn tail_lines(&self, max_lines: usize, max_bytes: usize) -> String {
        if max_lines == 0 || max_bytes == 0 {
            return String::new();
        }
        let live = self.live().trim_end_matches('\n');
        if live.is_empty() {
            return String::new();
        }
        let mut start = 0usize;
        let mut seen = 0usize;
        for (idx, b) in live.as_bytes().iter().enumerate().rev() {
            if *b == b'\n' {
                seen += 1;
                if seen == max_lines {
                    start = idx + 1;
                    break;
                }
            }
        }
        let slice = &live[start..];
        let cut = slice.len().saturating_sub(max_bytes);
        slice[slice.ceil_char_boundary(cut)..].to_owned()
    }

    pub(super) fn finished_chunk(&self, offset: u64, status: String, exit_code: Option<i32>) -> JobOutputChunk {
        let (text, offset, next_offset, truncated) = self.read_from(offset);
        JobOutputChunk { found: true, running: false, status, exit_code, text, offset, next_offset, truncated }
    }
}
