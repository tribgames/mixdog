//! The owner-open rows a thread records, and what of them survives a rewind.

use super::*;

impl SessionActor {
    /// The card `key` of a visualize open a session working for this one drew in its panel. The header holds every card the
    /// thread keeps, the pending ones included, so a card told again is no second one: that telling is answered once what
    /// is stored before it, the first telling's record included, is durable.
    pub(super) fn owner_open(&mut self, key: String, row: Value, stored: oneshot::Sender<Result<(), RunError>>) {
        if super::super::owner_opens::entry(&self.projected.header, &key).is_some() {
            self.outbox.push(None, Change::Barrier, Vec::new(), vec![Effect::ItemAck(stored)]);
            return;
        }
        // A row of a valid id always makes a record; `stored`, dropped otherwise, tells its waiter it was not stored.
        let Some([(meta, _), (row, shown)]) = self.owner_open_records(&key, row, 0) else { return };
        self.outbox.begin_unit(false);
        self.accept_record(meta, Class::Normal, Display::None, Vec::new(), Vec::new());
        self.accept_record(row, Class::Normal, shown, Vec::new(), vec![Effect::ItemAck(stored)]);
        self.outbox.end_unit();
    }

    /// The records of card `key`: its header entry, then its `generation`th row.
    pub(super) fn owner_open_records(&self, key: &str, mut row: Value, generation: u64) -> Option<[(Record, Display); 2]> {
        let iid = super::super::owner_opens::row_id(key, generation);
        row["id"] = json!(iid);
        let change = super::super::owner_opens::kept(key, &row, self.acked_end, generation);
        let (record, shown) = Self::display_record(None, &iid, row)?;
        Some([(Record::Meta(MetaRecord { op: None, change: Slot::Inline(change) }), Display::None), (Record::Item(record), Display::Items(shown))])
    }

    /// What a rewind to `to` makes of the cards whose rows it takes (those written at or after it): a card whose turn the
    /// rewind keeps is shown again by a new row, one of a turn it takes (`cut` of the card's turn) leaves the header.
    pub(super) fn owner_opens_after_rewind(&self, to: u64, cut: &dyn Fn(Option<&str>) -> bool) -> Vec<(Record, Display)> {
        let mut gone = Vec::new();
        let mut records = Vec::new();
        for (key, entry) in super::super::owner_opens::entries(&self.projected.header) {
            if entry.since < to {
                continue;
            }
            if cut(entry.owner_turn()) {
                gone.push(key.to_owned());
            } else {
                records.extend(self.owner_open_records(key, entry.row.clone(), entry.generation + 1).into_iter().flatten());
            }
        }
        if !gone.is_empty() {
            let change = super::super::owner_opens::forgotten(gone);
            records.insert(0, (Record::Meta(MetaRecord { op: None, change: Slot::Inline(change) }), Display::None));
        }
        records
    }

    /// [`Self::owner_opens_after_rewind`], accepted after the rewind, with [`Self::skill_grants_after_rewind`].
    pub(super) fn reshow_owner_opens(&mut self, to: u64, cut: &dyn Fn(Option<&str>) -> bool) {
        let grants = self.skill_grants_after_rewind(cut);
        for (record, display) in grants.into_iter().map(|record| (record, Display::None)).chain(self.owner_opens_after_rewind(to, cut)) {
            self.accept_record(record, Class::Normal, display, Vec::new(), Vec::new());
        }
    }

    /// The record by which a rewind forgets the user's invocations of skills reserved for them made in the turns it takes
    /// (`cut`); `None` when it takes none of them.
    pub(super) fn skill_grants_after_rewind(&self, cut: &dyn Fn(Option<&str>) -> bool) -> Option<Record> {
        let change = super::super::skill_grants::after_rewind(&self.projected.header, cut)?;
        Some(Record::Meta(MetaRecord { op: None, change: Slot::Inline(change) }))
    }

    /// The turns a rewind to ordinal `to` takes of the rows in view: those shown and those not yet stored (a running turn's rows
    /// can be in only one of the two). Every cleanup of what those turns leave (the loop one of them opened, the user's invocations
    /// of skills, the cards of work they launched) goes by this one set.
    pub(super) fn turns_from(&self, to: u64) -> std::collections::HashSet<String> {
        self.projected
            .window
            .iter()
            .chain(&self.acked.window)
            .filter(|row| row.ordinal.is_none_or(|ordinal| ordinal >= to))
            .filter_map(|row| super::super::view::meta(&row.item).turn_id.as_ref().map(|turn| turn.as_str().to_owned()))
            .collect()
    }
}
