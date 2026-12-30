use super::*;

impl SessionActor {
    /// `pushAsyncAgentResponse` behind Node's card gates (`execution-delivery.mjs`): the completion's card, a new row or
    /// the last inbound agent card extended. The card is a record of its own from the moment it shows (a display record,
    /// amended when a later completion extends it), so it is one occurrence where it showed, live and reopened; the
    /// completion's queued copy names it, and the row its turn stores shows nothing beside it.
    pub(super) fn completion_card(&mut self, content: &str, meta: &Value, expect_notification: bool) {
        // A stopping core takes no command's, agent's nor tool call's end: the next start tells it, and shows it then.
        if self.core_stops() && matches!(meta.get("execution_surface").and_then(Value::as_str), Some("shell" | "agent" | "tool")) {
            return;
        }
        let Some(card) = self.cards.admit(content, meta) else { return };
        let shown = if card { self.store_card(content, meta) } else { None };
        if !expect_notification
            || meta.get("model_visible") == Some(&Value::Bool(false))
            || self.deleting
            || self.tombstoned
            || self.cell.closed.load(SeqCst)
            || self.acked.header.get("closed") == Some(&Value::Bool(true))
        {
            return;
        }
        // The listener queues this completion's model copy itself, with no row of its own
        // (`suppressDisplay`): its card (or the earlier one it would duplicate) stands for it.
        let Some(execution) = meta.get("execution_id").and_then(Value::as_str).map(mixdog_js::js_trim).filter(|e| !e.is_empty()) else { return };
        let qid = mixdog_store::completion_receipts::queue_id(execution, content);
        if self.projected.queue.iter().any(|q| q.qid == qid)
            || mixdog_store::completion_receipts::contains(&self.projected.header, &qid)
            || self.stops.latched_identity(&mixdog_store::work_stops::queued(&qid)).is_some()
            || self.completion_suppressed_by_provenance(Some(execution), Some(&qid))
        {
            return;
        }
        match self.listened.get_mut(execution) {
            Some(existing) => {
                if shown.is_some() {
                    *existing = shown;
                }
            }
            None => {
                self.listened.insert(execution.to_owned(), shown);
            }
        }
    }

    /// The card of a completion, stored as the completion itself (the row is built from it on every read): its id.
    fn store_card(&mut self, content: &str, meta: &Value) -> Option<String> {
        let previous = match self.projected.live.last() {
            Some(live) => Some(live.item.clone()),
            None => self.projected.window.back().map(|row| (*row.item).clone()),
        };
        let completion = super::super::transcript::Completion { content, meta };
        let id = new_id();
        let now = self.deps.clock.now_ms();
        let (row, extends) = super::super::transcript::agent_response_row(&completion, &id, previous.as_ref(), now)?;
        if !extends {
            self.show_stored(None, &id, super::super::transcript::stored_card(&completion, &id, now))?;
            return Some(id);
        }
        // The card extended is a record: an amend adds this completion to it, and the row in view is replaced where it stands.
        let id = row.get("id").and_then(Value::as_str)?.to_owned();
        let iid = text(&id, "itemId").ok()?;
        let mut card = super::super::transcript::row_item(
            row.clone(),
            &super::super::transcript::RowCtx { turn: None, message: None, counts_prompt: false, source: None },
        );
        super::super::reads::mark_history_position(&mut card, &id, 0);
        let note = Note::new(
            "item/completed",
            &ItemNotificationParams { thread_id: self.id.clone(), turn_id: TurnId::from(""), item: card.clone(), room_view: None, texts: Vec::new() },
        );
        let body = super::super::transcript::stored_extension(&completion, now);
        let amend = Record::Amend(AmendRecord { iid, op: None, refs: Vec::new().try_into().expect("empty list fits"), body: Slot::Inline(body) });
        let entry = self.accept_record_entry(amend, Class::Normal, Display::None, Vec::new(), Vec::new());
        self.accept_view_after(Some(entry), Change::Card(card), vec![note], Vec::new());
        Some(id)
    }

    /// A row the transcript keeps that is no message of the conversation (a notice, a completion's card): a display
    /// record of its own, shown as it is stored, which a reopen reads back where it stands. Its outbox entry.
    pub(super) fn show_stored(&mut self, turn: Option<&TurnId>, id: &str, row: Value) -> Option<u64> {
        self.show_stored_then(turn, id, row, Vec::new()).ok()
    }

    /// [`Self::show_stored`] with `effects` that run when the record is released; they are handed back when no record
    /// can be made of the row.
    pub(super) fn show_stored_then(&mut self, turn: Option<&TurnId>, id: &str, row: Value, effects: Vec<Effect>) -> Result<u64, Vec<Effect>> {
        let Some((record, shown)) = Self::display_record(turn, id, row) else { return Err(effects) };
        Ok(self.accept_record_entry(Record::Item(record), Class::Normal, Display::Items(shown), Vec::new(), effects))
    }

    /// A turn's end, stored as a record of the turn ([`TurnEndForm::Display`]): the end row the transcript holds when
    /// the turn closes, which every reader shows from this record and from no message of the turn.
    pub(super) fn store_end(&mut self, turn: &TurnId, row: serde_json::Map<String, Value>, effects: Vec<Effect>) -> Result<u64, Vec<Effect>> {
        let id = row.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
        self.show_stored_then(Some(turn), &id, Value::Object(row), effects)
    }

    pub(super) fn display_record(turn: Option<&TurnId>, id: &str, row: Value) -> Option<(ItemRecord, Vec<Shown>)> {
        let record = ItemRecord {
            iid: text(id, "itemId").ok()?,
            turn: turn.map(|turn| text(turn.as_str(), "turnId")).transpose().ok()?,
            role: None,
            form: Form::Display,
            model: false,
            visible: true,
            archive: None,
            op: None,
            prompt: None,
            refs: Vec::new().try_into().expect("empty list fits"),
            body: Slot::Inline(row),
        };
        let Slot::Inline(body) = &record.body else { return None };
        let shown = super::super::transcript::display_item(&record, body).map(Shown::Item).into_iter().collect();
        Some((record, shown))
    }

    /// A coded transcript notice storing `code`, `params`, and optional raw `detail` beside the English fallback `text`.
    pub(in crate::session) fn notice_coded(
        &mut self,
        turn: Option<&TurnId>,
        text: &str,
        tone: &str,
        notice: mixdog_agent::env::NoticePayload,
    ) -> Option<String> {
        self.notice_with(turn, text, tone, Some(&notice))
    }

    /// A notice the user reads in the transcript (`pushNotice(text, tone, {transcript: true})`): `{kind: 'notice', id,
    /// text, tone}`, stored, of `turn` when a turn says it; `text` is already polished. Its row's id.
    pub(super) fn notice_with(&mut self, turn: Option<&TurnId>, text: &str, tone: &str, notice: Option<&mixdog_agent::env::NoticePayload>) -> Option<String> {
        let id = new_id();
        self.show_stored(turn, &id, notice_row(&id, text, tone, notice))?;
        Some(id)
    }

    /// Whether a card stands for the completion's row `body`: the row then shows nothing. The row names the card for as
    /// long as its record is in the history ([`Self::with_facts`]).
    pub(super) fn card_stands(&self, body: &Value) -> bool {
        body.pointer(CARD_ID).is_some_and(Value::is_string)
    }
}

pub(super) fn notice_row(id: &str, text: &str, tone: &str, notice: Option<&mixdog_agent::env::NoticePayload>) -> Value {
    let mut row = json!({ "kind": "notice", "id": id, "text": text, "tone": tone });
    if let Some(notice) = notice {
        notice_fields(&mut row, notice);
    }
    row
}
