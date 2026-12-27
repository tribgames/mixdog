//! The text segments of the response streaming now, and the thoughts among them.

use super::*;

/// The text segments of the response streaming now, in order (`committedSegments` and the open segment of `turn-stream.mjs`):
/// each a live item of its own, with how many bytes of the response's text it holds. The start of a tool block or of a thought
/// closes the open one (`closeAssistantSegment`), and text after it opens the next under a new id; a closed segment's id is
/// never reused. The response commits as one assistant message (the model's context), whose row names its segments
/// ([`Segments::take`]).
#[derive(Default)]
pub(crate) struct Segments {
    closed: Vec<Segment>,
    open: Option<Segment>,
    /// The response's tool calls streamed so far.
    pub(super) calls: usize,
    /// Everything shown of the response, in order.
    pub(super) shown: String,
    /// A progress update is part of what was shown: the response's own text is then not what its segments cut.
    pub(super) updates: bool,
    /// The segment that last took text of the response's own: the answer's row, when the response is the turn's last.
    answer: Option<ItemId>,
}

struct Segment {
    id: ItemId,
    /// Its bytes of the text: none for a thought.
    len: usize,
    /// How many of the response's tool calls streamed before it.
    after: usize,
    /// It is a thought that came after something else the response showed, or whose words were still to come as its text began.
    thought: Option<Thought>,
}

impl Segment {
    fn text(id: ItemId, len: usize, after: usize) -> Self {
        Self { id, len, after, thought: None }
    }
}

impl Segments {
    /// `text` streams: into the open segment, else a new one. The segment's id, and whether it opened now. An `update` is a
    /// progress update: shown where the text is, no part of the response's text.
    pub(super) fn extend(&mut self, text: &str, update: bool) -> (ItemId, bool) {
        self.shown.push_str(text);
        let (id, opened) = match &mut self.open {
            Some(open) => {
                open.len += text.len();
                (open.id.clone(), false)
            }
            None => {
                let id = new_item_id();
                self.open = Some(Segment::text(id.clone(), text.len(), self.calls));
                (id, true)
            }
        };
        if update {
            self.updates = true;
        } else if !text.trim().is_empty() {
            self.answer = Some(id.clone());
        }
        (id, opened)
    }

    /// The response's message holds `content`. One read whole streamed none of it: after updates it is a segment of its own,
    /// ahead of the calls as a whole text's row is.
    pub(super) fn answered(&mut self, content: &str) {
        if self.updates && self.answer.is_none() && !content.trim().is_empty() {
            self.close();
            let id = new_item_id();
            self.shown.push_str(content);
            self.closed.push(Segment::text(id.clone(), content.len(), 0));
            self.answer = Some(id);
        }
    }

    /// A tool call of the response streamed whole: a segment after it shows after its card.
    pub(super) fn called(&mut self) {
        self.calls += 1;
    }

    /// Closes the open segment: its id, when one was open.
    pub(super) fn close(&mut self) -> Option<ItemId> {
        let open = self.open.take()?;
        let id = open.id.clone();
        self.closed.push(open);
        Some(id)
    }

    /// Whether text streams into a segment now.
    pub(super) fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// Whether the response showed anything yet.
    pub(super) fn shows(&self) -> bool {
        self.calls > 0 || self.open.is_some() || !self.closed.is_empty()
    }

    /// A thought that came after what the response has shown so far; one that has its place already is told anew there.
    pub(super) fn thought(&mut self, thought: Thought) {
        if let Some(segment) = self.closed.iter_mut().find(|segment| segment.id == thought.id) {
            segment.thought = Some(thought);
            return;
        }
        self.close();
        self.closed.push(Segment { id: thought.id.clone(), len: 0, after: self.calls, thought: Some(thought) });
    }

    /// The thought `id` shows no row: its place goes.
    pub(super) fn withdraw(&mut self, id: &ItemId) {
        self.closed.retain(|segment| segment.id != *id);
    }

    /// The segments taken whole as a dead attempt's shown output settles for display only, the next attempt starting
    /// afresh: each one with the text it showed, blank ones included.
    pub(super) fn drain_display(&mut self) -> Vec<ShownPart> {
        let mut all = std::mem::take(&mut self.closed);
        all.extend(self.open.take());
        self.calls = 0;
        let shown = std::mem::take(&mut self.shown);
        self.updates = false;
        self.answer = None;
        let mut offset: usize = 0;
        all.into_iter()
            .map(|segment| {
                if let Some(thought) = segment.thought {
                    return ShownPart::Thought(thought);
                }
                let end = offset.saturating_add(segment.len).min(shown.len());
                let slice = shown.get(offset..end).unwrap_or_default().to_owned();
                offset = end;
                ShownPart::Text(segment.id, slice)
            })
            .collect()
    }

    /// The response's segments, taken whole as its message commits: the row's id (its first text's; none when it showed no
    /// text) and what the row's `meta` names of the showing, which the transcript reads back to show the same rows. `segments`
    /// when the text was not shown whole before the calls, as more than one or after a call, or a thought is among it (`[{id, len, after}]`, `len` in
    /// bytes of the shown text, `after` the tool calls before it; `thought` the row of a thought among them), and `shownText`
    /// when progress updates were shown among it: the text shown, which the message's own text then is not. `answerId`, when
    /// that row is not just the response's own text: the segment its answer is (none: only updates were shown).
    pub(super) fn take(&mut self) -> (Option<ItemId>, serde_json::Map<String, Value>) {
        let mut all = std::mem::take(&mut self.closed);
        all.extend(self.open.take());
        self.calls = 0;
        let (shown, updates, answer) = (std::mem::take(&mut self.shown), std::mem::take(&mut self.updates), self.answer.take());
        let first = all.iter().find(|segment| segment.thought.is_none()).map(|segment| segment.id.clone());
        let mut named = serde_json::Map::new();
        if all.len() > 1 || all.first().is_some_and(|segment| segment.after > 0 || segment.thought.is_some()) {
            let segments = all.iter().map(|Segment { id, len, after, thought }| {
                let mut segment = json!({ "id": id.as_str(), "len": len, "after": after });
                if let Some(thought) = thought {
                    segment["thought"] = thought.row();
                }
                segment
            });
            named.insert("segments".into(), Value::Array(segments.collect()));
        }
        if let Some(answer) = answer.filter(|answer| updates || Some(answer) != first.as_ref()) {
            named.insert("answerId".into(), json!(answer.as_str()));
        }
        if updates {
            named.insert("shownText".into(), Value::String(shown));
        }
        (first, named)
    }
}

/// The segments a crashed run's draft was shown as: its `text`, cut where its `thoughts` stood.
pub(super) fn drafted_segments(text: &str, thoughts: Vec<mixdog_core_session::session::turn_draft::DraftThought>) -> Segments {
    let mut segments = Segments::default();
    let mut at = 0;
    for held in thoughts.into_iter().filter(|held| held.thought.shows()) {
        // The place is that of the text as redacted when the draft was written, and what the file has of the text may end before it.
        let to = (at..=held.behind.min(text.len())).rev().find(|to| text.is_char_boundary(*to)).unwrap_or(at);
        if to > at {
            segments.extend(&text[at..to], false);
        }
        segments.thought(held.thought);
        at = to;
    }
    if at < text.len() {
        segments.extend(&text[at..], false);
    }
    segments
}

/// `row`'s `meta` with what it names of how its reply was shown ([`Segments::take`]).
pub(super) fn with_shown(row: &mut Value, named: serde_json::Map<String, Value>) {
    if !named.is_empty()
        && let Some(object) = row.as_object_mut()
        && let Some(meta) = object.entry("meta").or_insert_with(|| json!({})).as_object_mut()
    {
        meta.extend(named);
    }
}
