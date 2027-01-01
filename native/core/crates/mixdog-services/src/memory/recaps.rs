//! The memory's recaps as a compaction shares them ([`RecapStore`]): the ones that cover its rows are used, the ones it makes
//! are kept. A recap that says a sensitive value, and a conversation that was deleted, take part in neither.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use futures::future::BoxFuture;
use mixdog_agent::compact::recap::{Recap, RecapRow, RecapStore, RecapText};
use mixdog_js::js_trim;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::conversation::{Said, masked_values};
use super::cycles::CycleConfig;
use super::cycles::quality::Row;
use super::cycles::requests::spawn_in;
use super::cycles::rows::row_of;
use super::cycles::stretch::RecapWriter;
use super::error::Result;
use super::ingest::{SAME_MESSAGE_MS, SessionIngest};
use super::marked::mask_entries;
use super::session_search::ingest::Wanted;

/// What every conversation's store shares.
pub(crate) struct Recaps {
    pub writer: RecapWriter,
    pub ingest: SessionIngest,
    pub config: Arc<dyn CycleConfig>,
}

/// One conversation's recaps.
#[derive(Clone)]
pub(crate) struct ConversationRecaps {
    pub shared: Arc<Recaps>,
    pub session: String,
    pub cwd: String,
}

struct Entry {
    row: Row,
    item: Option<String>,
    root: Option<i64>,
}

fn role(row: &RecapRow) -> &'static str {
    if row.user { "user" } else { "assistant" }
}

/// The entry of each row: under its item's id; else the only one that says the same at the same moment; else the only one near
/// it stored without an id, where the row is the only message of the whole conversation that can have been it: of those that
/// say the same, `told`. Without them such rows have none, and their places come second.
fn matched(rows: &[RecapRow], entries: &[Entry], told: Option<&[Said]>) -> (Vec<Option<i64>>, Vec<usize>) {
    let mut untold = Vec::new();
    let named: HashMap<&str, i64> = entries.iter().filter_map(|entry| Some((entry.item.as_deref()?, entry.row.id))).collect();
    let mut found: Vec<Option<i64>> = rows.iter().map(|row| named.get(row.id.as_str()).copied()).collect();
    let mut taken: HashSet<i64> = found.iter().flatten().copied().collect();
    for (at, row) in rows.iter().enumerate() {
        if found[at].is_some() {
            continue;
        }
        let text = js_trim(&row.text);
        let same: Vec<&Entry> = entries
            .iter()
            .filter(|entry| !taken.contains(&entry.row.id) && entry.row.role.as_deref() == Some(role(row)) && js_trim(&entry.row.content) == text)
            .collect();
        let only = |fits: &dyn Fn(&Entry) -> bool| {
            let mut fitting = same.iter().filter(|entry| fits(entry));
            fitting.next().filter(|_| fitting.next().is_none()).copied()
        };
        let near = |a: i64, b: i64| (a - b).abs() <= SAME_MESSAGE_MS;
        let said_once = |entry: &&Entry| {
            let mut said = told
                .iter()
                .copied()
                .flatten()
                .filter(|said| said.user == row.user && js_trim(&said.text) == text && said.at.is_none_or(|at| near(at, entry.row.ts)));
            said.next().is_some_and(|said| said.item == row.id) && said.next().is_none()
        };
        let certain = only(&|entry| entry.row.ts == row.ts_ms);
        let likely = if certain.is_none() { only(&|entry| entry.item.is_none() && near(entry.row.ts, row.ts_ms)) } else { None };
        if likely.is_some() && told.is_none() {
            untold.push(at);
        }
        if let Some(entry) = certain.or_else(|| likely.filter(said_once)) {
            taken.insert(entry.row.id);
            found[at] = Some(entry.row.id);
        }
    }
    (found, untold)
}

/// What memory holds of a compaction's rows.
struct Held {
    entries: Vec<Entry>,
    /// Each row's entry.
    found: Vec<Option<i64>>,
    /// The messages of the rows `found` has a gap for, as the conversation stored them.
    conversation: Vec<Said>,
}

impl ConversationRecaps {
    fn takes_part(&self) -> bool {
        self.shared.config.cycles_enabled() && !self.shared.ingest.is_deleted(&self.session)
    }

    /// The conversation's entries that can be `rows`.
    async fn entries(&self, rows: &[RecapRow]) -> Result<Vec<Entry>> {
        let ids: Vec<&str> = rows.iter().map(|row| row.id.as_str()).collect();
        // A row whose message records no time has 0.
        let times = || rows.iter().map(|row| row.ts_ms).filter(|at| *at > 0);
        let from = times().min().unwrap_or(0).saturating_sub(SAME_MESSAGE_MS);
        let to = times().max().unwrap_or(0).saturating_add(SAME_MESSAGE_MS);
        let found = self
            .shared
            .writer
            .db
            .query(
                "SELECT id, ts, role, content, session_id, project_id, item_id, chunk_root FROM entries
                 WHERE session_id = $1 AND (item_id = ANY($2) OR ts BETWEEN $3 AND $4) ORDER BY ts, id",
                &[&self.session, &ids, &from, &to],
            )
            .await?;
        Ok(found.iter().map(|row| Entry { row: row_of(row), item: row.get("item_id"), root: row.get("chunk_root") }).collect())
    }

    /// What memory holds of `rows`, once what they mask is masked there too: after a restart they alone tell what was marked.
    async fn held(&self, rows: &[RecapRow]) -> Result<Held> {
        let held = self.placed(rows).await?;
        let content: HashMap<i64, &str> = held.entries.iter().map(|entry| (entry.row.id, entry.row.content.as_str())).collect();
        let values: Vec<String> =
            rows.iter().zip(&held.found).filter_map(|(row, id)| Some(masked_values(content.get(&(*id)?)?, &row.text))).flatten().collect();
        if values.is_empty() {
            return Ok(held);
        }
        mask_entries(&self.shared.writer.db, &self.session, &values, &[]).await?;
        self.placed(rows).await
    }

    async fn placed(&self, rows: &[RecapRow]) -> Result<Held> {
        let entries = self.entries(rows).await?;
        let (found, _) = matched(rows, &entries, None);
        if !found.contains(&None) {
            return Ok(Held { entries, found, conversation: Vec::new() });
        }
        let missing: Vec<String> = rows.iter().zip(&found).filter(|(_, id)| id.is_none()).map(|(row, _)| row.id.clone()).collect();
        let conversation = self.said(Wanted::Items(&missing)).await;
        self.held_beside(rows, conversation).await
    }

    async fn said(&self, wanted: Wanted<'_>) -> Vec<Said> {
        match self.shared.writer.conversations.read(&self.session, wanted).await {
            Ok(said) => said.unwrap_or_default(),
            Err(error) => {
                super::cycles::log(&format!("[recaps] rows without an id stay unmatched: {}\n", error.message()));
                Vec::new()
            }
        }
    }

    async fn held_beside(&self, rows: &[RecapRow], conversation: Vec<Said>) -> Result<Held> {
        let at: HashMap<&str, i64> = conversation.iter().filter_map(|said| Some((said.item.as_str(), said.at?))).collect();
        let timed: Vec<RecapRow> = rows
            .iter()
            .map(|row| RecapRow { ts_ms: if row.ts_ms > 0 { row.ts_ms } else { at.get(row.id.as_str()).copied().unwrap_or(0) }, ..row.clone() })
            .collect();
        let entries = self.entries(&timed).await?;
        let (mut found, untold) = matched(&timed, &entries, None);
        let stored: HashSet<&str> = conversation.iter().map(|said| said.item.as_str()).collect();
        let texts: HashSet<&str> =
            untold.into_iter().map(|at| &timed[at]).filter(|row| stored.contains(row.id.as_str())).map(|row| js_trim(&row.text)).collect();
        if !texts.is_empty() {
            let texts: Vec<String> = texts.into_iter().map(str::to_owned).collect();
            found = matched(&timed, &entries, Some(&self.said(Wanted::Saying(&texts)).await)).0;
        }
        Ok(Held { entries, found, conversation })
    }

    /// Whether a recap says a value marked in this conversation.
    fn exposes(&self, element: &str, text: &str) -> bool {
        let conversations = &self.shared.writer.conversations;
        conversations.exposes(&self.session, element) || conversations.exposes(&self.session, text)
    }

    async fn read(&self, rows: &[RecapRow]) -> Result<Vec<Recap>> {
        if rows.is_empty() || !self.takes_part() {
            return Ok(Vec::new());
        }
        let Held { entries, found, .. } = self.held(rows).await?;
        let place: HashMap<i64, usize> = found.into_iter().enumerate().filter_map(|(at, id)| Some((id?, at))).collect();
        let roots: Vec<i64> = entries.iter().filter(|entry| place.contains_key(&entry.row.id)).filter_map(|entry| entry.root).collect();
        // Every member of a recap counts, also one that is no row of these.
        let held = self
            .shared
            .writer
            .db
            .query(
                "SELECT root.id, root.element, root.category, root.summary, array_agg(member.id) AS members
                 FROM entries root JOIN entries member ON member.chunk_root = root.id
                 WHERE root.id = ANY($1) AND root.is_root = 1 AND NULLIF(btrim(root.summary), '') IS NOT NULL
                 GROUP BY root.id",
                &[&roots],
            )
            .await?;
        let mut recaps: Vec<(usize, Recap)> = held
            .iter()
            .filter_map(|root| {
                let mut at: Vec<usize> = root.get::<_, Vec<i64>>("members").iter().map(|id| place.get(id).copied()).collect::<Option<_>>()?;
                at.sort_unstable();
                let (first, last) = (*at.first()?, *at.last()?);
                let text = |key: &str| root.get::<_, Option<String>>(key).unwrap_or_default();
                (last - first + 1 == at.len() && !self.exposes(&text("element"), &text("summary"))).then(|| {
                    let recap = Recap {
                        first: rows[first].id.clone(),
                        last: rows[last].id.clone(),
                        element: text("element"),
                        category: text("category"),
                        text: text("summary"),
                    };
                    (first, recap)
                })
            })
            .collect();
        recaps.sort_by_key(|(first, _)| *first);
        Ok(recaps.into_iter().map(|(_, recap)| recap).collect())
    }

    /// Stores what memory lacks of `rows`, then the recaps.
    pub(crate) async fn write(&self, rows: &[RecapRow], recaps: Vec<Recap>) -> Result<()> {
        if !self.takes_part() {
            return Ok(());
        }
        let shared = &self.shared;
        let mut held = self.held(rows).await?;
        if held.found.contains(&None) {
            // As the conversation stored them: a row alone does not say who typed it.
            let missing: HashSet<&str> = rows.iter().zip(&held.found).filter(|(_, id)| id.is_none()).map(|(row, _)| row.id.as_str()).collect();
            let conversations = &shared.writer.conversations;
            let messages: Vec<Value> = held
                .conversation
                .iter()
                .filter(|said| missing.contains(said.item.as_str()))
                .map(|said| {
                    let mut row = said.row.clone();
                    row["content"] = conversations.shown(&self.session, &said.text).into();
                    row
                })
                .collect();
            if !messages.is_empty() {
                let args = json!({ "sessionId": self.session, "cwd": self.cwd, "messages": messages, "fullTranscript": true });
                shared.ingest.ingest_session(&args).await?;
                held = self.held_beside(rows, held.conversation).await?;
            }
        }
        let Held { entries, found, .. } = held;
        let by_id: HashMap<i64, &Row> = entries.iter().map(|entry| (entry.row.id, &entry.row)).collect();
        let cancel = CancellationToken::new();
        for recap in recaps {
            let place = |id: &str| rows.iter().position(|row| row.id == id);
            let (Some(first), Some(last)) = (place(&recap.first), place(&recap.last)) else { continue };
            if first > last || self.exposes(&recap.element, &recap.text) {
                continue;
            }
            let Some(members) = found.get(first..=last).and_then(|ids| ids.iter().map(|id| by_id.get(&(*id)?).copied().cloned()).collect::<Option<Vec<Row>>>())
            else {
                continue;
            };
            // A row in a recap gets no vector afterwards.
            let ids: Vec<i64> = members.iter().map(|row| row.id).collect();
            if let Err(error) = shared.writer.embeddings.embed_rows(&ids).await {
                super::cycles::log(&format!("[recaps] a compaction's rows have no vectors: {error}\n"));
            }
            // Deleted or marked while it was being made or embedded.
            if !self.takes_part() {
                return Ok(());
            }
            let text = RecapText { element: recap.element, category: recap.category, text: recap.text };
            shared.writer.commit(&members, &text, &cancel).await?;
        }
        Ok(())
    }
}

impl RecapStore for ConversationRecaps {
    fn stored(&self, rows: Vec<RecapRow>) -> BoxFuture<'_, std::result::Result<Vec<Recap>, String>> {
        Box::pin(async move { self.read(&rows).await.map_err(|error| error.message()) })
    }

    /// Goes on in the background: a compaction does not wait for the rows' vectors.
    fn keep(&self, rows: Vec<RecapRow>, recaps: Vec<Recap>) -> BoxFuture<'_, std::result::Result<(), String>> {
        let this = self.clone();
        let _writing = spawn_in(self.shared.writer.db.scope(), "memory-recaps-keep", async move {
            if let Err(error) = this.write(&rows, recaps).await {
                super::cycles::log(&format!("[recaps] a compaction's recap was not kept: {}\n", error.message()));
            }
        });
        Box::pin(async { Ok(()) })
    }
}
