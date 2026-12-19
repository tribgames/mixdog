use std::borrow::Cow;
use std::ops::Range;
use std::sync::Arc;

use serde::Deserialize;
use serde_json::value::RawValue;

use super::{Kept, LaunchProvenance, Payload, StoreState, WorkKind, WorkState};

// Validate the non-indexed strings without retaining them. The synchronous undo API cannot do disk I/O.
#[derive(Deserialize)]
#[serde(transparent)]
struct Text<'a> {
    #[serde(borrow)]
    _text: Cow<'a, str>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Header<'a> {
    task_id: String,
    origin_thread: String,
    turn_id: Option<Box<str>>,
    parent_task_id: Option<Box<str>>,
    operation: Option<String>,
    #[serde(default)]
    runtime_id: String,
    state: WorkState,
    admitted_at_ms: u64,
    settled_at_ms: Option<u64>,
    #[serde(rename = "kind")]
    _kind: WorkKind,
    #[serde(default, rename = "hostPid")]
    _host_pid: u32,
    #[serde(default, rename = "ownsWorkerSession")]
    _owns_worker_session: bool,
    #[serde(default, rename = "promoted")]
    _promoted: bool,
    #[serde(default, rename = "hasSurvivors")]
    _has_survivors: bool,
    #[serde(borrow, rename = "toolCallId")]
    _tool_call_id: Option<Text<'a>>,
    #[serde(borrow, rename = "label")]
    _label: Option<Text<'a>>,
    #[serde(borrow, rename = "workerSessionId")]
    _worker_session_id: Option<Text<'a>>,
    #[serde(borrow, rename = "workerTurnId")]
    _worker_turn_id: Option<Text<'a>>,
    #[serde(borrow, rename = "queuedId")]
    _queued_id: Option<Text<'a>>,
    #[serde(borrow, rename = "completionQid")]
    _completion_qid: Option<Text<'a>>,
}

struct Page {
    bytes: Box<[u8]>,
    original_len: usize,
}

impl Page {
    fn pack(bytes: &[u8]) -> Arc<Self> {
        let packed = zstd::bulk::compress(bytes, 1).ok().filter(|packed| packed.len() < bytes.len());
        Arc::new(Self { bytes: packed.map_or_else(|| bytes.into(), Vec::into_boxed_slice), original_len: bytes.len() })
    }

    fn unpack(&self) -> Cow<'_, [u8]> {
        if self.bytes.len() == self.original_len {
            Cow::Borrowed(&self.bytes)
        } else {
            Cow::Owned(zstd::bulk::decompress(&self.bytes, self.original_len).expect("internally compressed work history"))
        }
    }
}

#[derive(Clone)]
pub(super) struct Row {
    page: Arc<Page>,
    range: Range<usize>,
}

impl Row {
    pub(super) fn settled(record: &LaunchProvenance) -> Self {
        // The existing pretty-printed file nests each row inside the records array.
        let json = serde_json::to_string_pretty(record).expect("serializable launch record").replace('\n', "\n    ");
        Self { page: Page::pack(json.as_bytes()), range: 0..json.len() }
    }

    #[cfg(test)]
    pub(super) fn same_page(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.page, &other.page)
    }
}

/// Sequential reads share the last inflated page, including when a write copies the original JSON forward.
#[derive(Default)]
pub(super) struct Reader<'a> {
    current: Option<&'a Page>,
    bytes: Cow<'a, [u8]>,
}

impl<'a> Reader<'a> {
    pub(super) fn bytes(&mut self, row: &'a Row) -> &[u8] {
        if !self.current.is_some_and(|page| std::ptr::eq(page, row.page.as_ref())) {
            self.current = None;
            self.bytes = Cow::Borrowed(&[]);
            self.bytes = row.page.unpack();
            self.current = Some(&row.page);
        }
        &self.bytes[row.range.clone()]
    }
}

#[derive(Default)]
pub(super) struct Loader {
    bytes: Vec<u8>,
    rows: Vec<(String, Range<usize>)>,
}

impl Loader {
    pub(super) fn push(&mut self, state: &mut StoreState, json: &RawValue) -> serde_json::Result<()> {
        let header: Header<'_> = serde_json::from_str(json.get())?;
        let runtime_id = state.name(&header.runtime_id);
        let at = state.alive.entry(runtime_id.clone()).or_default();
        *at = (*at).max(header.admitted_at_ms);
        if !header.state.is_terminal() {
            state.put(serde_json::from_str(json.get())?);
            return Ok(());
        }
        let start = self.bytes.len();
        self.bytes.extend_from_slice(json.get().as_bytes());
        let kept = Kept {
            origin_thread: state.name(&header.origin_thread),
            runtime_id,
            operation: header.operation.as_deref().map(|op| state.name(op)),
            turn_id: header.turn_id,
            parent_task_id: header.parent_task_id,
            settled_at_ms: header.settled_at_ms,
            released_at: None,
            payload: Payload::Pending,
            unsaved: false,
        };
        self.rows.push((header.task_id.clone(), start..self.bytes.len()));
        state.records.insert(header.task_id, kept);
        if self.bytes.len() >= zstd::zstd_safe::DCtx::out_size() {
            self.finish(state);
        }
        Ok(())
    }

    pub(super) fn finish(&mut self, state: &mut StoreState) {
        if self.rows.is_empty() {
            return;
        }
        let page = Page::pack(&self.bytes);
        for (id, range) in self.rows.drain(..).rev() {
            let kept = &mut state.records[&id];
            if matches!(kept.payload, Payload::Pending) {
                kept.payload = Payload::Archived(Row { page: page.clone(), range });
            }
        }
        self.bytes.clear();
    }
}
