//! The source rows grep context shows: read in ranged chunks per file, the windows a page needs and no more, kept
//! across budget retries and fan-out sections.

use super::*;

type Window = (u64, u64);
type SourceRead<'a> = Pin<Box<dyn Future<Output = Result<Option<(FileStat, FileBytes)>, ToolError>> + Send + 'a>>;
const SOURCE_CHUNK: u64 = 64 * 1024;
const CONTEXT_LOAD_CONCURRENCY: usize = 8;

/// One invocation's source rows, shared by budget retries and fan-out sections. An unreadable file falls back to
/// the printed matches, not to a partly read context. Keep the first-seen file order when issuing reads.
#[derive(Default)]
pub(in crate::fs) struct SourceCache(pub(super) HashMap<AbsPath, Option<Source>>);

#[derive(Default)]
pub(super) struct Source {
    pub(super) lines: HashMap<u64, String>,
    covered: Vec<Window>,
    offsets: BTreeMap<u64, u64>,
    eof: Option<u64>,
    version: Option<FileStat>,
    utf16_le: Option<bool>,
}

fn merge_windows(windows: &mut Vec<Window>) {
    windows.sort_unstable();
    let mut kept = 0;
    for i in 0..windows.len() {
        let (first, last) = windows[i];
        if kept > 0 && first <= windows[kept - 1].1.saturating_add(1) {
            windows[kept - 1].1 = windows[kept - 1].1.max(last);
        } else {
            windows[kept] = (first, last);
            kept += 1;
        }
    }
    windows.truncate(kept);
}

impl SourceCache {
    pub(super) async fn load(&mut self, ctx: &ToolContext, selected: &[Anchor<'_>], span: Span) -> Result<(), ToolError> {
        use futures::stream::StreamExt;

        let mut positions = HashMap::<&AbsPath, usize>::new();
        let mut files = Vec::<(&AbsPath, Vec<Window>)>::new();
        for anchor in selected {
            let at = *positions.entry(anchor.abs).or_insert_with(|| {
                files.push((anchor.abs, Vec::new()));
                files.len() - 1
            });
            files[at].1.push((anchor.line.saturating_sub(span.before).max(1), anchor.line.saturating_add(span.after)));
        }
        let mut pending = Vec::<(AbsPath, Vec<Window>, Source)>::new();
        for (path, mut windows) in files {
            merge_windows(&mut windows);
            match self.0.get(path) {
                Some(None) => continue,
                Some(Some(source)) if source.missing(&windows).is_empty() => continue,
                _ => {
                    let source = self.0.remove(path).flatten().unwrap_or_default();
                    pending.push((path.clone(), windows, source));
                }
            }
        }
        if pending.is_empty() {
            return Ok(());
        }
        // Even an all-three-byte UTF-8 prefix this long can't fit the largest context budget. A giant line
        // remains oversized without storing its remainder; a line that can be delivered is never clipped.
        let line_cap = super::super::common::grep_max_bytes().max(512).saturating_add(1).saturating_mul(3);
        let roots = super::super::path_admit::roots_of(ctx.cwd.as_path());
        let mut stream = futures::stream::iter(pending)
            .map(|(path, windows, mut source)| {
                let roots = &roots;
                async move {
                    if ctx.cancel.is_cancelled() {
                        return Err(super::super::common::cancelled());
                    }
                    if ctx.deadline.is_some_and(|deadline| mixdog_rt::time::Instant::from_std(deadline) <= mixdog_rt::time::Instant::now()) {
                        return Err(super::super::common::deadline_exceeded("grep", false));
                    }
                    if !super::super::common::followable(ctx, &path).await {
                        return Ok((path, None));
                    }
                    // Open without following a leaf link first so a swap after `followable` cannot redirect the open;
                    // only follow a leaf link that `followable` already admitted, then verify the handle's OS-reported
                    // path against `path_admit` before reading any chunk from that handle.
                    let opened = match guarded(ctx, "grep", ctx.files.open_read_versioned(ctx.io.interactive, path.clone(), false)).await? {
                        Ok(reader) => Ok(reader),
                        Err(err) if matches!(err.kind, mixdog_core_api::domain::fs::FsErrorKind::PermissionDenied) => {
                            guarded(ctx, "grep", ctx.files.open_read_versioned(ctx.io.interactive, path.clone(), true)).await?
                        }
                        Err(err) => Err(err),
                    };
                    let ok = match opened {
                        Ok(Some(reader)) => {
                            if opened_admitted(ctx, roots, reader.opened_path()).await? {
                                let reader = reader.as_ref();
                                source
                                    .fill(&windows, line_cap, |offset, max_len| {
                                        Box::pin(async move { Ok(guarded(ctx, "grep", reader.read_chunk(ctx.io.interactive, offset, max_len)).await?.ok()) })
                                    })
                                    .await?
                            } else {
                                false
                            }
                        }
                        Ok(None) => {
                            let path_ref = &path;
                            source
                                .fill(&windows, line_cap, |offset, max_len| {
                                    Box::pin(async move {
                                        if !super::super::common::followable(ctx, path_ref).await {
                                            return Ok(None);
                                        }
                                        Ok(guarded(ctx, "grep", ctx.files.read_versioned(ctx.io.interactive, path_ref.clone(), offset, max_len)).await?.ok())
                                    })
                                })
                                .await?
                        }
                        Err(_) => false,
                    };
                    Ok((path, ok.then_some(source)))
                }
            })
            .buffered(CONTEXT_LOAD_CONCURRENCY);
        while let Some(result) = stream.next().await {
            let (path, source) = result?;
            self.0.insert(path, source);
        }
        Ok(())
    }
}

/// Whether the path the OS reports for an opened handle meets `path_admit`: against the roots as given, else against
/// their real paths.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn opened_admitted(ctx: &ToolContext, roots: &[String], opened: Option<&std::path::Path>) -> Result<bool, ToolError> {
    let Some(opened) = opened else { return Ok(false) };
    let opened = opened.to_string_lossy().into_owned();
    if super::super::path_admit::string_refusal(roots, &opened, super::super::path_admit::Access::Read).is_none() {
        return Ok(true);
    }
    let base = ctx.cwd.as_path().to_path_buf();
    super::super::common::on_interactive(ctx, move || {
        let real_roots = super::super::path_admit::lane_roots(&base);
        super::super::path_admit::string_refusal(&real_roots, &opened, super::super::path_admit::Access::Read).is_none()
    })
    .await
}

impl Source {
    fn missing(&self, windows: &[Window]) -> Vec<Window> {
        let mut missing = Vec::new();
        let mut covered = self.covered.iter().copied().peekable();
        for &(mut first, last) in windows {
            let last = self.eof.map_or(last, |eof| last.min(eof));
            while first <= last {
                match covered.peek().copied() {
                    Some((_, end)) if end < first => {
                        covered.next();
                    }
                    Some((start, end)) if start <= first => {
                        if end >= last {
                            break;
                        }
                        first = end + 1;
                    }
                    Some((start, _)) if start <= last => {
                        missing.push((first, start - 1));
                        first = start;
                    }
                    _ => {
                        missing.push((first, last));
                        break;
                    }
                }
            }
        }
        missing
    }

    async fn fill<'a>(&mut self, windows: &[Window], line_cap: usize, mut read: impl FnMut(u64, u64) -> SourceRead<'a> + Send) -> Result<bool, ToolError> {
        let missing = self.missing(windows);
        let Some(&(first, _)) = missing.first() else { return Ok(true) };
        if let Some(le) = self.utf16_le {
            return self.fill_utf16(missing, line_cap, le, None, read).await;
        }
        let (mut line, mut offset) = self.offsets.range(..=first).next_back().map_or((1, 0), |(&n, &at)| (n, at));
        let mut pending = Vec::new();
        let mut clipped = false;
        let mut partial = false;
        let mut ranges = missing.iter().copied().peekable();
        while let Some(&(first, _)) = ranges.peek() {
            if !partial
                && line <= first
                && let Some((&next_line, &next_offset)) = self.offsets.range(line..=first).next_back()
            {
                (line, offset) = (next_line, next_offset);
            }
            let Some((version, bytes)) = read(offset, SOURCE_CHUNK).await? else {
                return Ok(false);
            };
            if self.version.get_or_insert(version.clone()) != &version {
                return Ok(false);
            }
            // Virtual files can report size zero even when reads return data. Only an empty read proves EOF.
            if bytes.bytes.is_empty() {
                if partial && line >= first {
                    self.store_line(line, &pending, clipped);
                }
                self.eof = Some(line - u64::from(!partial));
                break;
            }
            if bytes.offset != offset {
                return Ok(false);
            }
            if offset == 0
                && self.covered.is_empty()
                && self.eof.is_none()
                && let Some(le) = if bytes.bytes.starts_with(&[0xFF, 0xFE]) {
                    Some(true)
                } else if bytes.bytes.starts_with(&[0xFE, 0xFF]) {
                    Some(false)
                } else {
                    None
                }
            {
                self.utf16_le = Some(le);
                return self.fill_utf16(missing, line_cap, le, Some(bytes.bytes), read).await;
            }
            let base = offset;
            let mut rest = bytes.bytes.as_slice();
            let mut last_start = None;
            while let Some(&(first, last)) = ranges.peek() {
                if !partial
                    && line < first
                    && let Some((&next_line, &next_offset)) = self.offsets.range((line + 1)..=first).next_back()
                {
                    (line, offset) = (next_line, next_offset);
                    let Some(suffix) = bytes.bytes.get((offset - base) as usize..) else { break };
                    rest = suffix;
                }
                if rest.is_empty() {
                    break;
                }
                let newline = rest.iter().position(|&b| b == b'\n');
                let body = &rest[..newline.unwrap_or(rest.len())];
                let consumed = body.len() + usize::from(newline.is_some());
                offset += consumed as u64;
                rest = &rest[consumed..];
                if line >= first {
                    let keep = body.len().min(line_cap.saturating_sub(pending.len()));
                    pending.extend_from_slice(&body[..keep]);
                    clipped |= keep < body.len();
                }
                if newline.is_none() {
                    partial = true;
                    break;
                }
                if line >= first {
                    self.store_line(line, &pending, clipped);
                    pending.clear();
                    clipped = false;
                }
                line += 1;
                last_start = Some((line, offset));
                partial = false;
                if line > last {
                    // Keep the exact end of every fetched window, even when the chunk scans on for another window.
                    self.offsets.insert(line, offset);
                    ranges.next();
                }
            }
            if let Some((line, offset)) = last_start {
                self.offsets.insert(line, offset);
            }
        }
        self.covered.extend(missing);
        merge_windows(&mut self.covered);
        Ok(true)
    }

    fn store_line(&mut self, line: u64, bytes: &[u8], clipped: bool) {
        let bytes = if clipped { bytes } else { bytes.strip_suffix(b"\r").unwrap_or(bytes) };
        self.lines.insert(line, String::from_utf8_lossy(bytes).into_owned());
    }

    async fn fill_utf16<'a>(
        &mut self,
        missing: Vec<Window>,
        line_cap: usize,
        le: bool,
        mut first_chunk: Option<Vec<u8>>,
        mut read: impl FnMut(u64, u64) -> SourceRead<'a> + Send,
    ) -> Result<bool, ToolError> {
        let Some(&(first, _)) = missing.first() else { return Ok(true) };
        let (mut line, mut offset) = self.offsets.range(..=first).next_back().map_or((1, 2), |(&n, &at)| (n, at));
        let mut pending = Vec::<u16>::new();
        let mut clipped = false;
        let mut partial = false;
        let mut carry: Option<u8> = None;
        let mut ranges = missing.iter().copied().peekable();
        while let Some(&(first, _)) = ranges.peek() {
            let chunk = if let Some(initial) = first_chunk.take() {
                initial[2..].to_vec()
            } else {
                if !partial
                    && carry.is_none()
                    && line <= first
                    && let Some((&next_line, &next_offset)) = self.offsets.range(line..=first).next_back()
                {
                    (line, offset) = (next_line, next_offset);
                }
                let Some((version, bytes)) = read(offset, SOURCE_CHUNK).await? else {
                    return Ok(false);
                };
                if self.version.get_or_insert(version.clone()) != &version {
                    return Ok(false);
                }
                if bytes.bytes.is_empty() {
                    if carry.is_some() {
                        return Ok(false);
                    }
                    if partial && line >= first && !self.store_utf16_line(line, &pending, clipped, line_cap) {
                        return Ok(false);
                    }
                    self.eof = Some(line - u64::from(!partial));
                    break;
                }
                if bytes.offset != offset {
                    return Ok(false);
                }
                bytes.bytes
            };
            let mut last_start = None;
            let mut idx = 0usize;
            while let Some(&(first, last)) = ranges.peek() {
                let first_byte = match carry.take() {
                    Some(b) => b,
                    None => {
                        let Some(&b) = chunk.get(idx) else { break };
                        idx += 1;
                        offset += 1;
                        b
                    }
                };
                let Some(&second_byte) = chunk.get(idx) else {
                    carry = Some(first_byte);
                    break;
                };
                idx += 1;
                offset += 1;
                let unit = if le { u16::from_le_bytes([first_byte, second_byte]) } else { u16::from_be_bytes([first_byte, second_byte]) };
                if unit == u16::from(b'\n') {
                    if line >= first {
                        if !self.store_utf16_line(line, &pending, clipped, line_cap) {
                            return Ok(false);
                        }
                        pending.clear();
                        clipped = false;
                    }
                    line += 1;
                    last_start = Some((line, offset));
                    partial = false;
                    if line > last {
                        self.offsets.insert(line, offset);
                        ranges.next();
                    }
                } else {
                    partial = true;
                    if line >= first {
                        let at_cap = pending.len() >= line_cap;
                        let completes_surrogate = pending.len() == line_cap && pending.last().is_some_and(|&u| (0xD800..=0xDBFF).contains(&u));
                        if !at_cap || completes_surrogate {
                            pending.push(unit);
                        } else {
                            clipped = true;
                        }
                    }
                }
            }
            if let Some((line, offset)) = last_start {
                self.offsets.insert(line, offset);
            }
        }
        self.covered.extend(missing);
        merge_windows(&mut self.covered);
        Ok(true)
    }

    fn store_utf16_line(&mut self, line: u64, units: &[u16], clipped: bool, line_cap: usize) -> bool {
        let units = if clipped { units } else { units.strip_suffix(&[u16::from(b'\r')]).unwrap_or(units) };
        let Ok(text) = String::from_utf16(units) else {
            return false;
        };
        self.lines.insert(line, super::super::common::byte_prefix(&text, line_cap).to_owned());
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mixdog_core_api::domain::fs::EntryKind;

    fn version(len: u64, inode: u128) -> FileStat {
        FileStat { kind: EntryKind::File, len, modified: None, ctime: None, inode, device: 1, readonly: false }
    }

    fn chunk(bytes: &[u8], offset: u64, max_len: u64, version: FileStat) -> (FileStat, FileBytes) {
        let start = offset as usize;
        let end = (start + max_len as usize).min(bytes.len());
        let total_len = version.len;
        (version, FileBytes { offset, bytes: bytes[start..end].to_vec(), total_len })
    }

    #[tokio::test]
    async fn context_reads_only_ranged_chunks_and_reuses_covered_rows_when_refitting() {
        // A skipped line crosses two chunks; a selected UTF-8 codepoint crosses the third boundary.
        let mut bytes = vec![b'x'; (SOURCE_CHUNK * 3 - 5) as usize];
        bytes.extend_from_slice(b"\r\nab");
        bytes.extend_from_slice("한\r\n\n".as_bytes());
        bytes.extend_from_slice(b"invalid:\xff\r\nlast");
        let requests = std::sync::Mutex::new(Vec::new());
        let read_range = |offset, max_len| -> SourceRead<'_> {
            requests.lock().unwrap().push(offset);
            Box::pin(std::future::ready(Ok(Some(chunk(&bytes, offset, max_len, version(bytes.len() as u64, 1))))))
        };
        let mut source = Source::default();
        assert!(source.fill(&[(2, 4)], 24, read_range).await.unwrap());
        assert_eq!(source.lines.get(&1), None, "no retained body for a skipped line");
        assert_eq!(source.lines[&2], "ab한");
        assert_eq!(source.lines[&3], "");
        assert_eq!(source.lines[&4], "invalid:�");
        let reads = requests.lock().unwrap().len();
        assert!(source.fill(&[(3, 4)], 24, read_range).await.unwrap());
        assert_eq!(requests.lock().unwrap().len(), reads, "a narrower fit does not fetch source again");
        assert!(source.fill(&[(4, 9)], 24, read_range).await.unwrap());
        assert_eq!(source.lines[&5], "last");
        assert_eq!(source.lines.get(&6), None, "no phantom EOF line");
        assert_eq!(&requests.lock().unwrap()[reads..], &[bytes.len() as u64 - 4, bytes.len() as u64], "load only the new suffix and confirm EOF");
    }

    #[tokio::test]
    async fn context_rejects_a_replaced_file_when_expanding_cached_rows() {
        let mut source = Source::default();
        for (inode, body, windows, accepted) in [(1, b"a\nb\n".as_slice(), [(1, 1)], true), (2, b"x\ny\n".as_slice(), [(1, 2)], false)] {
            let read =
                |offset, max_len| -> SourceRead<'_> { Box::pin(std::future::ready(Ok(Some(chunk(body, offset, max_len, version(body.len() as u64, inode)))))) };
            assert_eq!(source.fill(&windows, 24, read).await.unwrap(), accepted);
        }
        assert_eq!(source.lines.get(&2), None, "the replacement never supplies a row to the original window");
    }

    #[tokio::test]
    async fn context_of_a_size_zero_source_continues_to_the_requested_line() {
        let mut bytes = vec![b'x'; SOURCE_CHUNK as usize + 1];
        bytes.extend_from_slice(b"\nmatch");
        let read = |offset, max_len| -> SourceRead<'_> { Box::pin(std::future::ready(Ok(Some(chunk(&bytes, offset, max_len, version(0, 1)))))) };
        let mut source = Source::default();
        assert!(source.fill(&[(2, 2)], 24, read).await.unwrap());
        assert_eq!(source.lines[&2], "match");
    }

    #[tokio::test]
    async fn context_expansion_skips_a_covered_line_spanning_multiple_chunks() {
        let mut bytes = b"before\n".to_vec();
        bytes.extend(std::iter::repeat_n(b'x', SOURCE_CHUNK as usize * 2));
        bytes.extend_from_slice(b"\nafter\nlater\n");
        let requests = std::sync::Mutex::new(Vec::new());
        let read = |offset, max_len| -> SourceRead<'_> {
            requests.lock().unwrap().push(offset);
            Box::pin(std::future::ready(Ok(Some(chunk(&bytes, offset, max_len, version(bytes.len() as u64, 1))))))
        };
        let mut source = Source::default();
        assert!(source.fill(&[(2, 2), (4, 4)], 24, read).await.unwrap());
        requests.lock().unwrap().clear();
        assert!(source.fill(&[(1, 4)], 24, read).await.unwrap());
        assert_eq!(source.lines[&1], "before");
        assert_eq!(source.lines[&3], "after");
        assert_eq!(*requests.lock().unwrap(), [0, bytes.len() as u64 - b"after\nlater\n".len() as u64]);
    }
}
