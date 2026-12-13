//! The title refold's step bound, counted on the real writer.
#![allow(clippy::disallowed_types, reason = "test-only check of the refold writer")]

use super::*;

/// Three placeholder titles behind the current labels' fold, the writer's step bound one row: each refold step rewrites at
/// most one, and the refold ends once all three carry the fold.
#[test]
fn a_refold_step_rewrites_at_most_the_writers_step_rows() {
    let dir = tempfile::tempdir().unwrap();
    drop(open_writer(&dir.path().join("store.sqlite"), Some(&runtime_ddl())).unwrap());
    let mut w = Writer::start(&dir.path().join("store.sqlite")).unwrap();
    w.step_rows = 1;
    for id in ["a", "b", "c"] {
        w.conn
            .execute_batch(&format!(
                "INSERT INTO sessions (id, dirty, status, deleted, log_id, newest_file_no, projected_file_no,
                     projected_offset, projected_ordinal, history_rev, row_count, visible_count, activity,
                     closed, archived, id_key, title_kind, title_fold, id_fold, summary)
                 VALUES ('{id}', 0, 'ok', 0, 'l', 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, CAST('{id}' AS BLOB), 'video', 'stale', '{id}', '{{}}');"
            ))
            .unwrap();
    }
    let folded = fold(w.labels.label(TitleKind::Video));
    let refolded = |w: &Writer| w.conn.query_row("SELECT count(*) FROM sessions WHERE title_fold = ?1", [&folded], |r| r.get::<_, i64>(0)).unwrap();
    w.refold = true;
    let mut steps = 0;
    while w.refold {
        let before = refolded(&w);
        w.maintenance_step(false);
        let changed = refolded(&w) - before;
        assert!(changed <= 1, "step {steps}: a refold step rewrote {changed} titles");
        steps += 1;
        assert!(steps < 10, "the refold does not end");
    }
    assert_eq!((refolded(&w), steps), (3, 4), "one title a step, then the step that finds none left");
}
