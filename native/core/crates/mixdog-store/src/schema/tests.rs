//! The format vectors (`vectors/*.json`, written by `vectors/generate.py`, an independent
//! encoder) checked against the frozen types, constants and DDL. The frame vectors run
//! through the store's own codec in `framing.rs`.

use std::collections::BTreeSet;

use mixdog_protocol::INLINE_MAX;
use rusqlite::Connection;
use serde::Deserialize;

use super::blob::MAX_REFS;
use super::bounded::*;
use super::frame::*;
use super::migration::Complete;
use super::migration::ItemState;
use super::migration::JournalRecord;
use super::migration::Manifest;
use super::migration::QuarantineCode;
use super::migration::QuarantineReason;
use super::record::Record;
use super::sql::*;
use crate::crc32c::crc32c;
const RECORDS: &str = include_str!("vectors/records.json");

#[derive(Deserialize)]
struct FramesDoc {
    constants: Constants,
}

#[derive(Deserialize)]
struct Constants {
    header_len: usize,
    hcrc_covered: usize,
    frame_overhead: usize,
    inline_max: usize,
    max_frame_payload: usize,
    crc32c_check_input: String,
    crc32c_check: String,
}

#[derive(Deserialize)]
struct RecordsDoc {
    records: Vec<Named>,
    journal: Vec<Named>,
    manifest: String,
    complete: String,
    reason: String,
}

#[derive(Deserialize)]
struct Named {
    name: String,
    payload: String,
}

fn records_doc() -> RecordsDoc {
    serde_json::from_str(RECORDS).expect("records.json")
}

/// Parses `text` as `T` and checks the writer reproduces the vector bytes.
fn round_trip<T>(name: &str, text: &str) -> T
where
    T: serde::de::DeserializeOwned + serde::Serialize,
{
    let value: T = serde_json::from_str(text).unwrap_or_else(|e| panic!("{name}: {e}"));
    assert_eq!(serde_json::to_string(&value).expect("encode"), text, "{name}");
    value
}

fn kind_of(payload: &str) -> String {
    let value: serde_json::Value = serde_json::from_str(payload).expect("json");
    value["k"].as_str().expect("k").to_string()
}

#[test]
fn every_record_kind_parses_and_encodes_to_its_vector() {
    let doc = records_doc();
    let mut kinds = BTreeSet::new();
    for named in &doc.records {
        round_trip::<Record>(&named.name, &named.payload);
        assert!(named.payload.starts_with("{\"k\":"), "{}", named.name);
        assert!(!named.payload.contains('\n'), "{}", named.name);
        kinds.insert(kind_of(&named.payload));
    }
    let expected: BTreeSet<String> =
        ["session", "meta", "item", "amend", "rewind", "compacted", "run", "approval", "queue", "op", "checkpoint", "model_switch", "draft", "work_stop"]
            .iter()
            .map(|s| s.to_string())
            .collect();
    assert_eq!(kinds, expected);
}

#[test]
fn migration_files_parse_and_encode_to_their_vectors() {
    let doc = records_doc();
    let mut kinds = BTreeSet::new();
    for named in &doc.journal {
        round_trip::<JournalRecord>(&named.name, &named.payload);
        kinds.insert(kind_of(&named.payload));
    }
    assert_eq!(kinds.len(), 9, "every journal kind has a vector");
    let manifest: Manifest = round_trip("manifest", &doc.manifest);
    assert!(manifest.items.windows(2).all(|w| w[0].key < w[1].key), "items sorted by key");
    let complete: Complete = round_trip("complete", &doc.complete);
    assert_eq!(complete.kinds.desktop_profile.quarantined_unexpected, 0);
    let reason: QuarantineReason = round_trip("reason", &doc.reason);
    assert_eq!(reason.expected, reason.code.expected());
}

#[test]
fn invalid_payloads_are_refused() {
    let digest = format!("sha256:{}", "a".repeat(64));
    let long_id = "x".repeat(ID_MAX + 1);
    let refs = format!("[{}]", vec![format!("\"{digest}\""); MAX_REFS + 1].join(","));
    for text in [
        // unknown field
        r#"{"k":"rewind","to_ordinal":1,"reason":"edit","extra":1}"#.to_string(),
        // missing field
        r#"{"k":"amend","iid":"a","body":{"inline":{}}}"#.to_string(),
        // slot without its tag
        r#"{"k":"amend","iid":"a","refs":[],"body":{"content":"x"}}"#.to_string(),
        // checkpoint carries no op
        format!(r#"{{"k":"checkpoint","op":{{"id":"a","method":"m","digest":"{digest}"}},"state":{{"inline":{{}}}}}}"#),
        // unknown kind
        r#"{"k":"segment"}"#.to_string(),
        // id over its bound
        format!(r#"{{"k":"amend","iid":"{long_id}","refs":[],"body":{{"inline":1}}}}"#),
        // too many refs
        format!(r#"{{"k":"amend","iid":"a","refs":{refs},"body":{{"inline":1}}}}"#),
        // malformed digest
        r#"{"k":"amend","iid":"a","refs":["sha256:AB"],"body":{"inline":1}}"#.to_string(),
        // body blob of another media type
        format!(r#"{{"k":"amend","iid":"a","refs":[],"body":{{"blob":{{"digest":"{digest}","bytes":1,"mediaType":"text/plain"}}}}}}"#),
        // unknown field inside the blob descriptor
        format!(r#"{{"k":"amend","iid":"a","refs":[],"body":{{"blob":{{"digest":"{digest}","bytes":1,"mediaType":"application/json","x":1}}}}}}"#),
        // op result over its bound
        format!(
            r#"{{"k":"rewind","to_ordinal":1,"reason":"edit","op":{{"id":"a","method":"m","digest":"{digest}","result":"{}"}}}}"#,
            "r".repeat(OP_RESULT_MAX)
        ),
    ] {
        assert!(serde_json::from_str::<Record>(&text).is_err(), "{}", &text[..text.len().min(120)]);
    }
}

/// A turn's end form is optional: a record written without it reads as having none and encodes to the bytes it was
/// read from, one with it keeps it in the declared order, and it admits no value outside its type. A reader whose
/// record type has no such field refuses the record whole (the unknown field of `invalid_payloads_are_refused`): a log
/// that holds it is not read by a build before it. A compaction holds no figures of its pass: a record naming them is
/// refused.
#[test]
fn a_turn_end_form_is_optional_and_strict() {
    use super::record::TurnEndForm;
    let old_run = r#"{"k":"run","rid":"r1","phase":"started","at":5}"#;
    let Record::Run(run) = round_trip::<Record>("run", old_run) else { panic!("a run") };
    assert_eq!(run.end, None);
    let new_run = r#"{"k":"run","rid":"r1","phase":"started","end":"display","at":5}"#;
    let Record::Run(run) = round_trip::<Record>("run", new_run) else { panic!("a run") };
    assert_eq!(run.end, Some(TurnEndForm::Display));
    for refused in [
        r#"{"k":"run","rid":"r1","phase":"started","end":"message"}"#,
        r#"{"k":"compacted","cid":"c1","figures":{"elapsed_ms":40},"replacement":{"inline":[]}}"#,
    ] {
        assert!(serde_json::from_str::<Record>(refused).is_err(), "{refused}");
    }
}

/// An out-of-line slot (body or prompt: one `Slot` type) admits only the protocol's digest
/// form, `sha256:` and 64 lowercase hex, and refuses every other with the digest error.
#[test]
fn a_body_blob_admits_only_a_well_formed_digest() {
    use super::blob::BODY_MEDIA_TYPE;
    use super::blob::Slot;
    let slot = |digest: &str| {
        serde_json::from_value::<Slot<serde_json::Value>>(serde_json::json!(
            {"blob": {"digest": digest, "bytes": 1, "mediaType": BODY_MEDIA_TYPE}}
        ))
    };
    assert!(slot(&format!("sha256:{}", "0a".repeat(32))).is_ok());
    for bad in [
        format!("sha256:{}", "A".repeat(64)),
        format!("sha256:{}", "a".repeat(63)),
        format!("sha256:{}", "a".repeat(65)),
        format!("sha256:{}g", "a".repeat(63)),
        format!("sha1:{}", "a".repeat(64)),
        "a".repeat(64),
        String::new(),
    ] {
        let err = slot(&bad).expect_err(&bad).to_string();
        assert!(err.contains("not a blob digest"), "{bad:?}: {err}");
    }
}

/// The largest encoding of every record kind, every non-body field at its type bound
/// (worst escaping) and the body slot inline at `INLINE_MAX`, fits `MAX_FRAME_PAYLOAD`.
#[test]
fn every_record_kind_fits_a_frame_at_its_type_bounds() {
    use serde_json::json;
    let text = |max: usize| "\u{1}".repeat(max);
    let id = text(ID_MAX);
    let name = text(NAME_MAX);
    let digest = format!("sha256:{}", "f".repeat(64));
    let body = json!("b".repeat(INLINE_MAX - 2));
    assert_eq!(encoded_len(&body), INLINE_MAX);
    let op = json!({
        "id": text(OP_ID_MAX), "method": name, "digest": digest,
        "result": "r".repeat(OP_RESULT_MAX - 2),
    });
    let slot = json!({ "inline": body });
    let big = u64::MAX;
    let neg = i64::MIN;
    // The largest inline model-switch entry: its strings are unbounded, its slot is not.
    let entry = |n: usize| json!({"provider": "p", "modelId": "m".repeat(n), "at": neg});
    let overhead = encoded_len(&entry(0));
    assert_eq!(encoded_len(&entry(INLINE_MAX - overhead)), INLINE_MAX);
    let switch = json!({ "inline": entry(INLINE_MAX - overhead) });
    let at = -2.2250738585072014e-308_f64;
    let records = [
        json!({"k": "session", "v": u32::MAX, "id": id, "log_id": text(LOG_ID_MAX),
               "base": {"session": id, "log_id": text(LOG_ID_MAX), "end_ordinal_exclusive": big},
               "origin": {"migration": {"manifest_sha256": text(SHA256_HEX_MAX), "item_key": text(ID_MAX + 8),
                                        "source_digest": digest}},
               "op": op, "header": {"inline": {"k": "b".repeat(INLINE_MAX - 8)}}}),
        json!({"k": "meta", "op": op, "change": {"inline": {"set": {}, "unset": ["u".repeat(INLINE_MAX - 22)]}}}),
        json!({"k": "item", "iid": id, "turn": id, "role": name, "form": "display", "model": false,
               "visible": false,
               "archive": {"seq": big, "at": at,
                           "origin": {"segment": {"id": id, "prev": id, "count": big, "bytes": big}}},
               "op": op,
               "prompt": {"blob": {"digest": digest, "bytes": big, "mediaType": "application/json"}},
               "refs": vec![digest.clone(); MAX_REFS], "body": slot}),
        json!({"k": "amend", "iid": id, "op": op, "refs": vec![digest.clone(); MAX_REFS], "body": slot}),
        json!({"k": "rewind", "to_ordinal": big, "reason": "rewind", "op": op}),
        json!({"k": "compacted", "cid": id, "summary_iid": id, "op": op,
               "replacement": {"inline": [{"iid": "i", "body": "b".repeat(INLINE_MAX - 25)}]}}),
        json!({"k": "run", "rid": id, "phase": "interrupted",
               "attribution": {"provider": name, "model": name, "account": name, "route": name,
                               "preset": name, "effort": name},
               "attempt": {"n": u32::MAX, "delivery": "ambiguous"}, "end": "display", "at": neg, "op": op, "detail": slot}),
        json!({"k": "approval", "aid": id, "rid": id, "phase": "requested", "by_client": id, "at": neg,
               "op": op, "body": slot}),
        json!({"k": "queue", "qid": id, "action": "enqueue", "reason": "cancelled", "op": op, "entry": slot}),
        json!({"k": "op", "op": op, "state": "externalPending", "at": neg, "detail": slot}),
        json!({"k": "model_switch", "anchor": {"iid": id, "ordinal": big}, "op": op, "entry": switch}),
        json!({"k": "draft", "rid": id, "body": slot}),
        json!({"k": "work_stop", "sid": id, "phase": "stopped", "at": neg, "body": slot}),
    ];
    let mut largest = 0;
    for value in records {
        let encoded = serde_json::to_string(&value).expect("encode");
        let record: Record = serde_json::from_str(&encoded).unwrap_or_else(|e| panic!("{}: {e}", value["k"]));
        let len = encoded_len(&record);
        assert!(len <= MAX_FRAME_PAYLOAD, "{}: {len}", value["k"]);
        largest = largest.max(len);
    }
    // The bound is the item kind's (the body inline at INLINE_MAX leaves the prompt none,
    // so it is a blob reference); NON_BODY_MAX keeps it with headroom.
    assert_eq!(largest - INLINE_MAX, 34_487, "update NON_BODY_MAX's note");
}

#[test]
fn item_state_machine() {
    use ItemState::*;
    let paths: [&[ItemState]; 4] = [
        &[Planned, Staged, Published, Verified, Disposed],
        &[Planned, Verified, Disposed],
        &[Planned, Staged, Published, Quarantined, Disposed],
        &[Planned, Quarantined, Disposed],
    ];
    for path in paths {
        assert!(path.windows(2).all(|w| w[0].can_advance(w[1])), "{path:?}");
    }
    for (from, to) in [(Published, Staged), (Verified, Quarantined), (Disposed, Planned), (Planned, Disposed)] {
        assert!(!from.can_advance(to), "{from:?} -> {to:?}");
    }
    assert!(QuarantineCode::CarriedSetAside.expected());
    assert!(!QuarantineCode::DigestMismatch.expected());
}

fn objects(conn: &Connection) -> Vec<(String, String, String)> {
    let mut stmt = conn.prepare("SELECT type, name, sql FROM sqlite_master WHERE sql IS NOT NULL ORDER BY type, name").expect("prepare");
    stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?))).expect("query").map(|row| row.expect("row")).collect()
}

fn pragma(conn: &Connection, name: &str) -> i64 {
    conn.query_row(&format!("PRAGMA {name}"), [], |row| row.get(0)).expect(name)
}

fn count(objects: &[(String, String, String)], kind: &str) -> usize {
    objects.iter().filter(|(t, _, _)| t == kind).count()
}

const SEARCHABLE: &str = "s.deleted = 0 AND s.classification IN ('task','project')";
const SEARCH_ORDER: &str = "ORDER BY s.archived, s.activity DESC, s.id_key";

#[test]
fn session_search_matches_the_desktop_contract() {
    let conn = Connection::open_in_memory().expect("open");
    conn.execute_batch(INDEX_DDL).expect("index ddl");
    let upsert = "INSERT INTO sessions (id, dirty, status, deleted, log_id, newest_file_no, projected_file_no,
            projected_offset, projected_ordinal, history_rev, row_count, visible_count, activity, closed,
            classification, archived, id_key, title_fold, preview_fold, cwd_fold, project_fold, id_fold,
            model_fold, source_fold, summary)
        VALUES (?1, 0, 'ok', 0, 'l', 0, 0, 0, 0, 0, 0, 0, ?2, 0, ?3, ?4, ?5, ?6, ?7, ?8, NULL, lower(?1), ?9,
            NULL, ?1)
        ON CONFLICT(id) DO UPDATE SET activity = excluded.activity, archived = excluded.archived,
            title_fold = excluded.title_fold, preview_fold = excluded.preview_fold";
    let rows = [
        ("sess_A", 5.0_f64, "task", 0, "store format spec", "last answer", "c:/project/sample", "claude-opus"),
        ("sess_b", 2.0, "project", 0, "시험 세션", "the spec review", "c:/work", "gpt-5"),
        ("sess_c", 9.0, "task", 1, "archived spec notes", "", "c:/x", "gpt-5"),
        ("sess_d", 7.0, "chat", 0, "spec in a chat", "", "c:/x", "gpt-5"),
        ("sess_e", 5.0, "task", 0, "other", "nothing", "c:/specs", "gpt-5"),
        ("Sess_e", 5.0, "task", 0, "other", "nothing", "c:/y", "gpt-5"),
    ];
    for (id, activity, class, archived, title, preview, cwd, model) in rows {
        conn.execute(upsert, rusqlite::params![id, activity, class, archived, session_id_key(id), title, preview, cwd, model]).expect("row");
    }
    let search = |needle: &str| -> Vec<String> {
        let phrase = format!("\"{}\"", needle.replace('"', "\"\""));
        let sql = format!(
            "SELECT s.id FROM session_search f JOIN sessions s ON s.sid = f.rowid
             WHERE session_search MATCH ?1 AND {SEARCHABLE} {SEARCH_ORDER} LIMIT 50"
        );
        let mut stmt = conn.prepare(&sql).expect("prepare");
        stmt.query_map([phrase], |row| row.get(0)).expect("query").map(|row| row.expect("row")).collect()
    };
    // Title, preview and cwd hits; not the `chat` row; the archived match ranks last even
    // though it is newest; equal activity breaks ties in localeCompare order.
    assert_eq!(search("spec"), ["sess_A", "sess_e", "sess_b", "sess_c"]);
    assert_eq!(search("opus"), ["sess_A"], "model");
    assert_eq!(search("sess_e"), ["sess_e", "Sess_e"], "id, folded");
    assert_eq!(search("험 세"), ["sess_b"]);
    assert_eq!(search("spec n"), ["sess_c"]);
    assert_eq!(search("specc:"), Vec::<String>::new(), "a needle never spans two fields");
    assert_eq!(search("SPEC"), Vec::<String>::new(), "the writer folds; the index does not");
    // A turn updates the preview: the next search sees it.
    conn.execute(upsert, rusqlite::params!["sess_b", 2.0, "project", 0, session_id_key("sess_b"), "시험 세션", "new reply", "c:/work", "gpt-5"]).expect("turn");
    assert_eq!(search("spec"), ["sess_A", "sess_e", "sess_c"]);
    conn.execute("DELETE FROM sessions WHERE id = 'sess_A'", []).expect("delete");
    assert_eq!(search("spec"), ["sess_e", "sess_c"]);
}

/// A `user_version` 1 core state file (the frozen v1 DDL, a row written) opens as version 2 with its rows intact and the new
/// `name` column empty; a second open changes nothing.
#[test]
fn state_v1_file_upgrades_to_v2_keeping_its_rows() {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("core.sqlite");
    {
        let conn = Connection::open(&path).expect("open");
        conn.execute_batch(include_str!("sql/state_v1.sql")).expect("v1 ddl");
        conn.execute("INSERT INTO projects (path, alias, hidden, hidden_rank, last_used_at) VALUES ('/p', 'Alias', 1, 0, 7)", []).expect("row");
    }
    assert_eq!(pragma(&Connection::open(&path).unwrap(), "user_version"), 1);
    for _ in 0..2 {
        crate::state::upgrade_v1(&path).expect("upgrade");
        let conn = Connection::open(&path).expect("reopen");
        assert_eq!(pragma(&conn, "user_version"), i64::from(STATE_USER_VERSION));
        let row: (String, Option<String>, i64, Option<String>) = conn
            .query_row("SELECT path, alias, last_used_at, name FROM projects", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .expect("row survives");
        assert_eq!(row, ("/p".to_owned(), Some("Alias".to_owned()), 7, None));
    }
}

fn new_ledger() -> Connection {
    let conn = Connection::open_in_memory().expect("open");
    conn.execute_batch("BEGIN IMMEDIATE").expect("begin");
    for script in LEDGER_NEW_SCRIPTS {
        conn.execute_batch(script).expect("ledger script");
    }
    conn.execute_batch("COMMIT").expect("commit");
    conn
}

const ROUTE_OPENAI: &str = r#"'["openai","gpt-5","api","lead","catalog",null,"live",0]'"#;

#[test]
fn both_v2_ledger_shapes_upgrade_to_the_new_schema() {
    for dev in [false, true] {
        let conn = Connection::open_in_memory().expect("open");
        conn.execute_batch(LEDGER_V2_BASE).expect("1.4.5 objects");
        if dev {
            conn.execute_batch(LEDGER_V2_DEV).expect("dev objects");
        }
        conn.execute_batch("PRAGMA user_version = 2").expect("v2");
        let v2 = objects(&conn);
        let expected = if dev { (18, 7, 1, 32) } else { (13, 7, 1, 16) };
        assert_eq!((count(&v2, "table"), count(&v2, "index"), count(&v2, "view"), count(&v2, "trigger")), expected);
        conn.execute_batch(&format!(
            "INSERT INTO usage_routes VALUES (1, {ROUTE_OPENAI});
             INSERT INTO usage_sessions VALUES (1, 'sess_a');
             INSERT INTO usage_events VALUES (X'0001', 1, 20260101, 1, 1, 10, 20, 0, 0, 0.1, 2000);"
        ))
        .expect("rows");
        conn.execute_batch("BEGIN IMMEDIATE").expect("begin");
        if dev {
            conn.execute_batch(LEDGER_DROP_DEV).expect("drop dev");
        }
        conn.execute_batch(LEDGER_V3_DELTA).expect("v3");
        conn.execute_batch("COMMIT").expect("commit");
        assert_eq!(objects(&conn), objects(&new_ledger()), "dev={dev}");
        assert_eq!(pragma(&conn, "user_version"), i64::from(LEDGER_USER_VERSION));
        // Either way the per-session sums are then built by the resumable step (cursor 0).
        let state: (i64, i64) = conn.query_row("SELECT complete, next FROM usage_session_days_state", [], |row| Ok((row.get(0)?, row.get(1)?))).expect("state");
        assert_eq!(state, (0, 0), "dev={dev}");
    }
}

const FRAMES: mixdog_testkit::Fixture = mixdog_testkit::fixture_const!("src/schema/vectors/frames.json");
fn frames_doc() -> FramesDoc {
    serde_json::from_str(&FRAMES).expect("frames.json")
}
#[test]
fn constants_match_the_independent_generator() {
    let c = frames_doc().constants;
    assert_eq!(c.header_len, HEADER_LEN);
    assert_eq!(c.hcrc_covered, HCRC_COVERED);
    assert_eq!(c.frame_overhead, FRAME_OVERHEAD);
    assert_eq!(c.inline_max, INLINE_MAX);
    assert_eq!(c.max_frame_payload, MAX_FRAME_PAYLOAD);
    assert_eq!(c.crc32c_check, format!("{CRC32C_CHECK:08x}"));
    assert_eq!(crc32c(c.crc32c_check_input.as_bytes()), CRC32C_CHECK);
    assert_eq!(SEPARATORS, [ORDINAL_DIGITS, LEN_AT + LEN_DIGITS, CRC_AT + CRC_DIGITS, HCRC_AT + HCRC_DIGITS]);
    assert_eq!(SEPARATORS.map(|at| at + 1)[..3], [LEN_AT, CRC_AT, HCRC_AT]);
    assert_eq!((HCRC_COVERED, HCRC_AT + HCRC_DIGITS + 1), (HCRC_AT, HEADER_LEN));
    assert_eq!(REVERSE_SCAN_MAX, 9 * 1024 * 1024);
}
