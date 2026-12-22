//! The text segments of the response streaming now.

use super::*;

/// The text segments of the response streaming now, in order (`committedSegments` and the open segment of `turn-stream.mjs`):
/// each a live item of its own, with how many bytes of the response's text it holds. A tool block's start closes the open one
/// (`closeAssistantSegment`), and text after it opens the next under a new id; a closed segment's id is never reused. The
/// response commits as one assistant message (the model's context), whose row names its segments ([`Segments::take`]).
#[derive(Default)]
pub(crate) struct Segments {
    /// Each segment: its id, its bytes of the text, and how many of the response's tool calls streamed before it.
    pub(super) closed: Vec<(ItemId, usize, usize)>,
    pub(super) open: Option<(ItemId, usize, usize)>,
    /// The response's tool calls streamed so far.
    pub(super) calls: usize,
    /// Everything shown of the response, in order.
    pub(super) shown: String,
    /// A progress update is part of what was shown: the response's own text is then not what its segments cut.
    pub(super) updates: bool,
    /// The segment that last took text of the response's own: the answer's row, when the response is the turn's last.
    pub(super) answer: Option<ItemId>,
}

impl Segments {
    /// `text` streams: into the open segment, else a new one. The segment's id, and whether it opened now. An `update` is a
    /// progress update: shown where the text is, no part of the response's text.
    pub(super) fn extend(&mut self, text: &str, update: bool) -> (ItemId, bool) {
        self.shown.push_str(text);
        let (id, opened) = match &mut self.open {
            Some((id, len, _)) => {
                *len += text.len();
                (id.clone(), false)
            }
            None => {
                let id = new_item_id();
                self.open = Some((id.clone(), text.len(), self.calls));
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
            self.closed.push((id.clone(), content.len(), 0));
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
        let id = open.0.clone();
        self.closed.push(open);
        Some(id)
    }

    /// The segments taken whole as a dead attempt's shown output settles for display only, the next attempt starting
    /// afresh: each one with the text it showed, blank ones included.
    pub(super) fn drain_display(&mut self) -> Vec<(ItemId, String)> {
        let mut all = std::mem::take(&mut self.closed);
        all.extend(self.open.take());
        self.calls = 0;
        let shown = std::mem::take(&mut self.shown);
        self.updates = false;
        self.answer = None;
        let mut offset: usize = 0;
        all.into_iter()
            .map(|(id, len, _)| {
                let end = offset.saturating_add(len).min(shown.len());
                let slice = shown.get(offset..end).unwrap_or_default().to_owned();
                offset = end;
                (id, slice)
            })
            .collect()
    }

    /// The response's segments, taken whole as its message commits: the row's id (its first segment's) and what the row's
    /// `meta` names of the showing, which the transcript reads back to show the same rows. `segments` when the text was not
    /// shown whole before the calls, as more than one or after a call (`[{id, len, after}]`, `len` in bytes of the shown
    /// text, `after` the tool calls before it), and `shownText` when progress updates were shown among it: the text shown,
    /// which the message's own text then is not. `answerId`, when that row is not just the response's own text: the segment
    /// its answer is (none: only updates were shown).
    pub(super) fn take(&mut self) -> Option<(ItemId, serde_json::Map<String, Value>)> {
        let mut all = std::mem::take(&mut self.closed);
        all.extend(self.open.take());
        self.calls = 0;
        let (shown, updates, answer) = (std::mem::take(&mut self.shown), std::mem::take(&mut self.updates), self.answer.take());
        let first = all.first()?.0.clone();
        let mut named = serde_json::Map::new();
        if all.len() > 1 || all[0].2 > 0 {
            named
                .insert("segments".into(), Value::Array(all.iter().map(|(id, len, after)| json!({ "id": id.as_str(), "len": len, "after": after })).collect()));
        }
        if let Some(answer) = answer.filter(|answer| updates || *answer != first) {
            named.insert("answerId".into(), json!(answer.as_str()));
        }
        if updates {
            named.insert("shownText".into(), Value::String(shown));
        }
        Some((first, named))
    }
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
