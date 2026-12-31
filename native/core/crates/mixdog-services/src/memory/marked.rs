//! What memory holds of a value marked sensitive after it was stored. Its rows take the marker, and a recap that says it is
//! thrown away: its rows are free again and recapped as they read now. A record of the conversation alone, never of the
//! value, stands until that is done, so a process that dies first makes it up at its next memory start
//! ([`MemoryStack::mask_marked_conversations`](super::boot::MemoryStack::mask_marked_conversations)).

use std::io;
use std::path::{Path, PathBuf};

use mixdog_fsio::{ReadProof, WriteProof};

use super::error::Result;
use super::pg::db::{Db, transaction};
use super::sensitive::mask;

const DIR: &str = "marked-conversations";

fn path(data_dir: &Path, id: &str) -> PathBuf {
    data_dir.join(DIR).join(format!("{id}.json"))
}

pub(crate) fn record<P: WriteProof>(lane: &P, data_dir: &Path, id: &str) -> io::Result<()> {
    mixdog_statefile::create_dir_all(lane, &data_dir.join(DIR))?;
    mixdog_statefile::write_file(lane, &path(data_dir, id), b"{}", &mixdog_statefile::Opts::default()).map_err(io::Error::other)?;
    Ok(())
}

pub(crate) fn outstanding<P: ReadProof>(lane: &P, data_dir: &Path) -> io::Result<Vec<String>> {
    Ok(super::deleted::names_in(lane, &data_dir.join(DIR))?.iter().filter_map(|name| name.strip_suffix(".json")).map(str::to_owned).collect())
}

pub(crate) fn settled<P: WriteProof>(lane: &P, data_dir: &Path, id: &str) -> io::Result<()> {
    super::deleted::removed(lane, &path(data_dir, id))
}

/// The entries of the session that hold a value, and the members of the recaps among them.
const HELD_SQL: &str = "
    WITH held AS (
      SELECT id FROM entries
      WHERE session_id = $1
        AND EXISTS (SELECT 1 FROM unnest($2::text[]) AS v(value)
                    WHERE strpos(content, value) > 0 OR strpos(COALESCE(element, ''), value) > 0 OR strpos(COALESCE(summary, ''), value) > 0)
    )
    SELECT id, content, is_root = 1 AS root, COALESCE(element, '') AS element, COALESCE(summary, '') AS summary
    FROM entries
    WHERE id IN (SELECT id FROM held) OR chunk_root IN (SELECT id FROM held)
    ORDER BY id
    FOR UPDATE";

/// The quality record vouches for the text a recap was made of; without one the recap stands as it is.
const TEXT_SQL: &str = "
    UPDATE entries SET content = $2, embedding = CASE WHEN chunk_root IS NULL THEN NULL ELSE embedding END WHERE id = $1";
const QUALITY_SQL: &str = "
    UPDATE entries SET chunk_quality = NULL
    WHERE chunk_quality IS NOT NULL AND id IN (SELECT chunk_root FROM entries WHERE id = ANY($1::bigint[]))";

const FREE_SQL: &str = "
    UPDATE entries
    SET chunk_root = NULL, is_root = 0, element = NULL, category = NULL, summary = NULL, chunk_quality = NULL, status = NULL,
        score = NULL, last_seen_at = NULL, summary_hash = NULL, reviewed_at = NULL, error_count = 0, duplicate_of = NULL,
        embedding = CASE WHEN id = ANY($1::bigint[]) THEN NULL ELSE embedding END
    WHERE id = ANY($1::bigint[]) OR chunk_root = ANY($1::bigint[])";

/// Masks `values` in the session's rows, `texts` (id, text) in full, and frees the rows of every recap that says one.
pub(crate) async fn mask_entries(db: &Db, session: &str, values: &[String], texts: &[(i64, String)]) -> Result<()> {
    if values.is_empty() && texts.is_empty() {
        return Ok(());
    }
    transaction(db, async |tx| {
        let held = if values.is_empty() { Vec::new() } else { tx.query(HELD_SQL, &[&session, &values]).await? };
        let says = |text: &str| values.iter().any(|value| text.contains(value.as_str()));
        let mut changed: Vec<(i64, String)> = held
            .iter()
            .map(|row| (row.get::<_, i64>("id"), row.get::<_, &str>("content")))
            .filter(|(id, text)| says(text) && texts.iter().all(|(whole, _)| whole != id))
            .map(|(id, text)| (id, mask(text, values)))
            .collect();
        changed.extend(texts.iter().cloned());
        for (id, text) in &changed {
            tx.execute(TEXT_SQL, &[id, text]).await?;
        }
        let ids: Vec<i64> = changed.iter().map(|(id, _)| *id).collect();
        tx.execute(QUALITY_SQL, &[&ids]).await?;
        let recaps: Vec<i64> =
            held.iter().filter(|row| row.get("root") && (says(row.get("element")) || says(row.get("summary")))).map(|row| row.get("id")).collect();
        if !recaps.is_empty() {
            tx.execute("UPDATE entries SET duplicate_of = NULL WHERE duplicate_of = ANY($1::bigint[])", &[&recaps]).await?;
            tx.execute("DELETE FROM entry_concepts WHERE entry_id = ANY($1::bigint[])", &[&recaps]).await?;
            tx.execute(FREE_SQL, &[&recaps]).await?;
        }
        Ok(())
    })
    .await
}
