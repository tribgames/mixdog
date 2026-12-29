//! Tests for Phase 1 JSON slot blob reclamation (`blob_gc`, FORMAT.md §4.3).
#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "test fixture setup and verification")]

use std::collections::BTreeMap;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;

use mixdog_core_api::domain::mock::MockOwnership;
use mixdog_core_api::domain::ownership::FenceReason;
use mixdog_protocol::INLINE_MAX;
use mixdog_rt::CancellationToken;
use mixdog_rt::DurabilityIo;
use mixdog_rt::InLane;
use mixdog_rt::LaneToken;
use mixdog_rt::testing::tokens;
use serde_json::json;

use super::*;
use crate::blobs::BlobStore;
use crate::blobs::body_blob;
use crate::encode::Encoded;
use crate::encode::encode_record;
use crate::fold::LineageIndex;
use crate::log::LogFile;
use crate::log::LogWriter;
use crate::log::OsIo;
use crate::log::WriterDeps;
use crate::log::WriterIo;
use crate::log::log_name;
use crate::log::open_log;
use crate::log_rewrite;
use crate::schema::blob::Slot;
use crate::schema::bounded::Digest;
use crate::schema::checkpoint::CheckpointState;
use crate::schema::migration::COMPLETE_PATH;
use crate::schema::migration::MANIFEST_PATH;
use crate::schema::migration::QUARANTINE_DIR;
use crate::schema::migration::STAGE_DIR;
use crate::schema::record::HeaderChange;
use crate::schema::record::ModelSwitchEntry;
use crate::schema::record::Record;
use crate::schema::record::ReplacementEntry;
use crate::sqlite::DirtyMark;
use crate::sqlite::SqliteStore;
use crate::summary::CatalogHead;

const LOG_ID: &str = "4f1c2a9e0b7d3c5a6e8f9012";

fn big(tag: &str) -> String {
    format!("{tag} {}", "x".repeat(INLINE_MAX + 128))
}

fn encoded(v: serde_json::Value) -> Encoded {
    encode_record(serde_json::from_value(v).expect("record")).expect("encodes")
}

fn session_rec(id: &str, base: Option<(&str, u64)>) -> Encoded {
    let mut v = json!({"k":"session","v":2,"id":id,"log_id":LOG_ID,"header":{"inline":{"title":id}}});
    if let Some((b, end)) = base {
        v["base"] = json!({"session":b,"log_id":LOG_ID,"end_ordinal_exclusive":end});
    }
    encoded(v)
}

fn meta_rec(key: &str, value: &str) -> Encoded {
    encoded(json!({"k":"meta","change":{"inline":{"set":{key:value},"unset":[]}}}))
}

fn compacted_rec(cid: &str, text: &str) -> Encoded {
    encoded(json!({
        "k":"compacted",
        "cid":cid,
        "replacement":{"inline":[{"iid":"m1","body":{"role":"user","content":text}}]}
    }))
}

fn model_switch_rec(text: &str) -> Encoded {
    encoded(json!({
        "k":"model_switch",
        "anchor":{"iid":"a","ordinal":1},
        "entry":{"inline":{"provider":"openai","modelId":text,"at":1}}
    }))
}

fn item_rec(iid: &str, content: &str) -> Encoded {
    encoded(json!({
        "k":"item","iid":iid,"role":"user","form":"message","model":true,"visible":true,"refs":[],
        "body":{"inline":{"content":content,"role":"user"}}
    }))
}

fn publish_raw(data: &Path, bytes: &[u8]) -> Digest {
    BlobStore::new(data).put_written(bytes)
}

/// A blob nothing tells the origin of: an older core's, or one the migration took in.
fn publish_unproven(data: &Path, bytes: &[u8]) -> Digest {
    let digest = crate::blobs::digest_of(bytes);
    crate::fsio::publish_file_with(&BlobStore::new(data).path(&digest), bytes, crate::fsio::Access::Inherit).unwrap();
    digest
}

fn publish_header_change(data: &Path, tag: &str) -> Digest {
    let mut set = serde_json::Map::new();
    set.insert("k".into(), json!(big(tag)));
    let bytes = serde_json::to_vec(&HeaderChange { set, unset: Vec::new(), patch: BTreeMap::new() }).unwrap();
    assert!(bytes.len() > INLINE_MAX);
    publish_raw(data, &bytes)
}

fn publish_compaction_replacement(data: &Path, tag: &str) -> Digest {
    let bytes = serde_json::to_vec(&vec![ReplacementEntry { iid: "m1".into(), body: json!({"role": "user", "content": big(tag)}) }]).unwrap();
    assert!(bytes.len() > INLINE_MAX);
    publish_raw(data, &bytes)
}

fn publish_checkpoint_state(data: &Path, tag: &str, header_blobs: BTreeMap<String, crate::schema::blob::BodyBlob>) -> Digest {
    let mut header = serde_json::Map::new();
    header.insert("title".into(), json!(big(tag)));
    for key in header_blobs.keys() {
        header.insert(key.clone(), serde_json::Value::Null);
    }
    let state = CheckpointState {
        log_id: LOG_ID.into(),
        covers_ordinal: 1,
        history_rev: 0,
        rows: 0,
        visible_rows: 0,
        base: None,
        base_cut: None,
        control: false,
        context: None,
        runs: Vec::new(),
        approvals: Vec::new(),
        queue: Vec::new(),
        header,
        header_blobs,
    };
    let bytes = serde_json::to_vec(&state).unwrap();
    assert!(bytes.len() > INLINE_MAX);
    publish_raw(data, &bytes)
}

fn publish_model_switch(data: &Path, tag: &str) -> Digest {
    let bytes = serde_json::to_vec(&ModelSwitchEntry { provider: "openai".into(), model_id: big(tag), at: 1 }).unwrap();
    assert!(bytes.len() > INLINE_MAX);
    publish_raw(data, &bytes)
}

fn write_log_records(data: &Path, dir: &Path, records: Vec<Encoded>) {
    std::fs::create_dir_all(dir).unwrap();
    crate::written::begin(data);
    let blobs = BlobStore::new(data);
    let mut buf = Vec::new();
    for (ordinal, rec) in records.into_iter().enumerate() {
        for b in rec.blobs() {
            blobs.put_unlaned(&b.bytes, |p, bytes| OsIo.publish(p, bytes)).unwrap();
        }
        crate::framing::encode_into(&mut buf, ordinal as u64, rec.payload());
    }
    std::fs::write(dir.join(log_name(0)), buf).unwrap();
}

async fn on_durability<R: Send + 'static>(f: impl FnOnce(&InLane<DurabilityIo>) -> R + Send + 'static) -> R {
    tokens().durability_io.submit(&CancellationToken::new(), f).expect("lane").await.expect("job ran")
}

fn open_index(data: &Path) -> SqliteStore {
    let (tx, rx) = std::sync::mpsc::channel();
    let data = data.to_path_buf();
    let _job = tokens()
        .maintenance_io
        .submit(&CancellationToken::new(), move |lane| {
            let _ = tx.send(SqliteStore::open(lane, tokens().sqlite_writer_thread, tokens().interactive_io, &data));
        })
        .expect("lane");
    rx.recv().expect("job ran").expect("index opens")
}

fn collect(data: &Path) -> Result<BlobReapReport, BlobReapError> {
    let ownership = MockOwnership::default();
    collect_blobs_inner(data, &ownership, &CancellationToken::new(), &mut NoopHooks)
}

/// A pass over chosen blobs takes those of them nothing references; one a session still names and one not chosen stay.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pass_over_chosen_blobs_takes_no_other() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().to_path_buf();
    let blobs = BlobStore::new(&data);
    let kept = meta_rec("kept", &big("kept"));
    let shared = kept.blobs()[0].digest.clone();
    write_log_records(&data, &data.join("sessions").join("s1"), vec![session_rec("s1", None), kept]);
    let (chosen, other) = (publish_header_change(&data, "chosen"), publish_header_change(&data, "other"));
    let of = [&chosen, &shared].map(|digest| hex(digest).to_owned()).into_iter().collect();
    let folder = data.clone();
    let job = tokens()
        .maintenance_io
        .submit(&CancellationToken::new(), move |lane| collect_chosen_blobs(lane, &folder, &MockOwnership::default(), &of, &CancellationToken::new()).unwrap());
    let report = job.unwrap().await.unwrap();
    assert_eq!((report.skipped, report.deleted_files), (None, 1));
    assert!(!blobs.path(&chosen).exists() && blobs.path(&shared).exists() && blobs.path(&other).exists());
}

/// Of the blobs nothing names those go a session's log wrote, whatever their schema; those that came from elsewhere stay, and
/// those no core told the origin of, their bytes a slot's or not.
#[tokio::test(flavor = "current_thread")]
async fn only_what_a_log_is_proven_to_have_written_goes() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path();
    let blobs = BlobStore::new(data);

    let kept = [meta_rec("kept", &big("kept-meta")), compacted_rec("c1", &big("kept-compaction")), model_switch_rec(&big("kept-switch"))];
    let kept_d: Vec<Digest> = kept.iter().map(|rec| rec.blobs()[0].digest.clone()).collect();
    write_log_records(data, &data.join("sessions").join("s1"), std::iter::once(session_rec("s1", None)).chain(kept).collect());

    let gone = [
        publish_header_change(data, "dead-meta"),
        publish_compaction_replacement(data, "dead-comp"),
        publish_checkpoint_state(data, "dead-cp", BTreeMap::new()),
        publish_model_switch(data, "dead-ms"),
        publish_raw(data, &item_rec("i1", &big("untyped-item")).blobs()[0].bytes),
        publish_raw(data, &serde_json::to_vec(&json!({"title": big("header")})).unwrap()),
    ];

    let slot = |tag: &str| serde_json::to_vec(&ModelSwitchEntry { provider: "openai".into(), model_id: big(tag), at: 1 }).unwrap();
    let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    png.resize(INLINE_MAX + 512, 0xAB);
    let unproven = publish_unproven(data, &slot("of an older core"));
    // A log that writes what is there already did not write it.
    assert_eq!(publish_raw(data, &slot("of an older core")), unproven);
    let (given, image, found) = (slot("given"), png, publish_raw(data, &slot("found by its digest")));
    let (store, looked) = (blobs.clone(), found.clone());
    let given = on_durability(move |lane| {
        assert!(store.len(lane, &looked).unwrap().is_some());
        [store.put(lane, &given).unwrap(), store.put(lane, &image).unwrap()]
    })
    .await;
    let small = publish_raw(data, &serde_json::to_vec(&HeaderChange::default()).unwrap());
    std::fs::remove_file(blobs.path(&publish_model_switch(data, "gone otherwise"))).unwrap();

    let report = collect(data).unwrap();
    assert!(report.completed());
    assert_eq!((report.deleted_files, report.skipped_non_slot), (6, 5));
    assert!(gone.iter().all(|digest| !blobs.path(digest).exists()));
    assert!(kept_d.iter().chain(&given).chain([&unproven, &found, &small]).all(|digest| blobs.path(digest).is_file()));

    // One that went and is stored again by somebody is no log's any more.
    let again = publish_unproven(data, &slot("dead-ms"));
    assert_eq!(again, gone[3]);
    assert_eq!(collect(data).unwrap().deleted_files, 0);

    // Those a log named go once it is gone.
    std::fs::remove_dir_all(data.join("sessions").join("s1")).unwrap();
    assert_eq!(collect(data).unwrap().deleted_files, 3);
    assert!(kept_d.iter().all(|digest| !blobs.path(digest).exists()));
    assert!(given.iter().chain([&unproven, &found, &small, &again]).all(|digest| blobs.path(digest).is_file()));
}

/// An older core that had the folder in between proves nothing: what the logs wrote before stays.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_was_written_before_an_older_core_ran_stays() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path();
    let blobs = BlobStore::new(data);
    open_index(data).close();
    let first = publish_header_change(data, "first");
    open_index(data).close();
    assert_eq!(collect(data).unwrap().deleted_files, 1, "the next start of this core goes on with what was written");
    assert!(!blobs.path(&first).exists());
    let before = publish_header_change(data, "before");
    // What an older core does with the folder at its start.
    assert_eq!(crate::fsio::sweep_tmp_unlaned(&data.join("migration")).unwrap(), 1);
    open_index(data).close();
    let after = publish_header_change(data, "after");
    assert_eq!(collect(data).unwrap().deleted_files, 1);
    assert!(blobs.path(&before).is_file() && !blobs.path(&after).exists());
}

/// A blob referenced ONLY inside `CheckpointState::header_blobs` of an out-of-line checkpoint state blob
/// is traced and kept.
#[test]
fn a_ref_only_inside_checkpoint_header_blobs_is_kept() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path();
    let blobs = BlobStore::new(data);

    let mut set = serde_json::Map::new();
    set.insert("only_via_header_blobs".into(), json!(big("header-blob-target")));
    let header_val_bytes = serde_json::to_vec(&HeaderChange { set, unset: Vec::new(), patch: BTreeMap::new() }).unwrap();
    let header_val_d = publish_raw(data, &header_val_bytes);
    let header_body_blob = body_blob(&header_val_bytes);

    let mut header_blobs = BTreeMap::new();
    header_blobs.insert("nested_change".into(), header_body_blob);
    let cp_state_d = publish_checkpoint_state(data, "outer-checkpoint", header_blobs);
    let cp_state_bytes = std::fs::read(blobs.path(&cp_state_d)).unwrap();

    // Write a session log whose ONLY reference to `header_val_d` is indirect through `cp_state_d`.
    let cp_record = Record::Checkpoint(crate::schema::record::CheckpointRecord { state: Slot::Blob(body_blob(&cp_state_bytes)) });
    let cp_encoded = Encoded::new(cp_record, Vec::new()).unwrap();
    write_log_records(data, &data.join("sessions").join("s_cp"), vec![session_rec("s_cp", None), cp_encoded]);

    // Sibling unreferenced blob of the exact same shape proves the collector actively deletes this schema.
    let unreferenced = publish_header_change(data, "sibling-dead");

    let report = collect(data).unwrap();
    assert!(report.completed());
    assert_eq!(report.deleted_files, 1);
    assert!(!blobs.path(&unreferenced).exists(), "unreferenced sibling is reclaimed");
    assert!(blobs.path(&cp_state_d).is_file(), "checkpoint state blob stays");
    assert!(blobs.path(&header_val_d).is_file(), "blob referenced only via header_blobs stays");
}

/// A deleted base session with a live fork keeps its logs (not purgeable) and therefore its blobs;
/// once the fork is also deleted and both are purged, the base's slot blobs are reclaimed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_deleted_base_with_a_live_fork_keeps_its_blobs_until_both_are_purged() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().to_path_buf();
    let store = Arc::new(open_index(&data));
    let blobs = BlobStore::new(&data);
    let ownership: Arc<dyn Ownership> = Arc::new(MockOwnership::default());
    let deps = WriterDeps { io: Arc::new(OsIo), blobs: blobs.clone(), ownership: ownership.clone(), index: store.clone() };

    async fn upsert_session(store: &SqliteStore, id: &str, base: Option<&str>) {
        let mut header = serde_json::Map::new();
        header.insert("id".into(), id.into());
        let head = CatalogHead { session: id.into(), log_id: LOG_ID.into(), base_session: base.map(str::to_owned), header: header.into() };
        store.upsert(head, DirtyMark::Set).await.unwrap();
    }

    upsert_session(&store, "b1", None).await;
    let base_dir = data.join("sessions").join("b1");
    let (mut w, ack) = on_durability({
        let (dir, deps) = (base_dir.clone(), deps.clone());
        move |l| LogWriter::create(l, &dir, session_rec("b1", None), deps).unwrap()
    })
    .await;
    store.project(ack.projection).await.unwrap();

    let base_meta = meta_rec("catalog", &big("base-slot"));
    let base_blob = base_meta.blobs()[0].digest.clone();
    let (w, ack) = on_durability(move |l| {
        let ack = w.append_barrier(l, vec![base_meta]).unwrap();
        (w, ack)
    })
    .await;
    store.project(ack.projection).await.unwrap();
    drop(w);

    upsert_session(&store, "f1", Some("b1")).await;
    let fork_dir = data.join("sessions").join("f1");
    let (_fw, fack) = on_durability({
        let (dir, deps) = (fork_dir.clone(), deps.clone());
        move |l| LogWriter::create(l, &dir, session_rec("f1", Some(("b1", 2))), deps).unwrap()
    })
    .await;
    store.project(fack.projection).await.unwrap();

    // Mark base deleted; fork still lives so purge_deleted keeps b1 and collect_blobs keeps base_blob.
    store.mark_deleted("b1").await.unwrap();
    assert!(store.purge_deleted(tokens().maintenance_io, data.clone()).await.unwrap().is_empty());
    let report = collect(&data).unwrap();
    assert!(report.completed());
    assert_eq!(report.deleted_files, 0);
    assert!(blobs.path(&base_blob).is_file(), "base blob stays while live fork reads base");

    // Delete fork too; purge removes both sessions, and collect_blobs now reclaims base_blob.
    store.mark_deleted("f1").await.unwrap();
    let mut purged = store.purge_deleted(tokens().maintenance_io, data.clone()).await.unwrap();
    purged.sort();
    assert_eq!(purged, ["b1", "f1"]);
    let report = collect(&data).unwrap();
    assert!(report.completed());
    assert_eq!(report.deleted_files, 1);
    assert!(!blobs.path(&base_blob).exists(), "base blob reclaimed once both base and fork are purged");
}

/// Blobs referenced in `sessions-rewrite/<id>/old/`, `new/`, `building/`, or `intent` are never deleted
/// while the rewrite folder exists; once the rewrite settles and its folder is removed, unreferenced
/// slot blobs from the old log are reclaimed.
#[test]
fn a_rewrite_old_new_building_and_intent_keep_their_blobs_until_settled() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path();
    let blobs = BlobStore::new(data);

    let old_meta = meta_rec("secret", &big("secret-482913"));
    let old_d = old_meta.blobs()[0].digest.clone();
    write_log_records(data, &data.join("sessions").join("s_rw"), vec![session_rec("s_rw", None), old_meta]);

    let new_replacement_text = big("redacted-replacement");
    let new_meta = meta_rec("secret", &new_replacement_text);
    let new_d = new_meta.blobs()[0].digest.clone();

    // Run `plan` to create `sessions-rewrite/s_rw/intent` referencing `new_d`.
    let repl_for_plan = new_replacement_text.clone();
    assert!(
        log_rewrite::plan_with_for_test(data, "s_rw", &OsIo, &blobs, &mut |record: &Record| match record {
            Record::Meta(_) => Some(Record::Meta(crate::schema::record::MetaRecord {
                op: None,
                change: Slot::Inline(HeaderChange {
                    set: [("secret".to_owned(), json!(repl_for_plan.clone()))].into_iter().collect(),
                    unset: Vec::new(),
                    patch: BTreeMap::new(),
                }),
            })),
            _ => None,
        })
        .unwrap()
    );

    // At this point `sessions/s_rw` references `old_d`, and ONLY `sessions-rewrite/s_rw/intent` references `new_d`.
    let report = collect(data).unwrap();
    assert!(report.completed());
    assert_eq!(report.deleted_files, 0);
    assert!(blobs.path(&old_d).is_file(), "old_d kept via sessions/");
    assert!(blobs.path(&new_d).is_file(), "new_d kept via sessions-rewrite/intent");

    // Simulate a crash mid-rewrite: new log in `sessions/s_rw`, old log moved to `sessions-rewrite/s_rw/old/`,
    // plus distinct blobs referenced ONLY in `building/` and `new/`.
    let building_meta = meta_rec("b", &big("building-only"));
    let building_only = building_meta.blobs()[0].digest.clone();
    let building_dir = data.join(REWRITE_DIR).join("s_rw").join("building");
    write_log_records(data, &building_dir, vec![session_rec("s_rw", None), building_meta]);
    let new_stage_meta = meta_rec("n", &big("new-stage-only"));
    let new_stage_only = new_stage_meta.blobs()[0].digest.clone();
    let new_stage_dir = data.join(REWRITE_DIR).join("s_rw").join("new");
    write_log_records(data, &new_stage_dir, vec![session_rec("s_rw", None), new_stage_meta]);
    // Move current `sessions/s_rw` to `old/` and put new log in `sessions/s_rw`.
    std::fs::rename(data.join("sessions").join("s_rw"), data.join(REWRITE_DIR).join("s_rw").join("old")).unwrap();
    write_log_records(data, &data.join("sessions").join("s_rw"), vec![session_rec("s_rw", None), new_meta]);

    // `old_d` is referenced ONLY in `old/`, `building_only` ONLY in `building/`, `new_stage_only` ONLY in `new/`.
    let report = collect(data).unwrap();
    assert!(report.completed());
    assert_eq!(report.deleted_files, 0);
    assert!(blobs.path(&old_d).is_file(), "old_d kept via sessions-rewrite/old/");
    assert!(blobs.path(&building_only).is_file(), "building_only kept via sessions-rewrite/building/");
    assert!(blobs.path(&new_stage_only).is_file(), "new_stage_only kept via sessions-rewrite/new/");
    assert!(blobs.path(&new_d).is_file(), "new_d kept via sessions/");

    // Once the rewrite folder is removed (step 8), `old_d`, `building_only`, and `new_stage_only` are reclaimed while `new_d` stays.
    std::fs::remove_dir_all(data.join(REWRITE_DIR).join("s_rw")).unwrap();
    let report = collect(data).unwrap();
    assert!(report.completed());
    assert_eq!(report.deleted_files, 3);
    assert!(!blobs.path(&old_d).exists(), "old_d reclaimed after rewrite folder removed");
    assert!(!blobs.path(&building_only).exists(), "building_only reclaimed after rewrite folder removed");
    assert!(!blobs.path(&new_stage_only).exists(), "new_stage_only reclaimed after rewrite folder removed");
    assert!(blobs.path(&new_d).is_file(), "new_d still kept via sessions/");
}

/// Logs under `migration/stage/`, `quarantine/`, and explicit `sessions-backup*` sibling folders keep
/// their blobs; non-root folders (such as `turn-worktree-snapshots-v1`, `backups`, `deploy-backups`,
/// `skill-backups`) are never walked and cannot fail a pass; an incomplete migration (`manifest.json`
/// without `complete.json`) skips collection altogether.
#[test]
fn migration_stage_quarantine_backup_and_incomplete_migration_gate_protect_blobs() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path();
    let blobs = BlobStore::new(data);

    let stage_meta = meta_rec("m", &big("migration-stage"));
    let stage_d = stage_meta.blobs()[0].digest.clone();
    write_log_records(data, &data.join(STAGE_DIR).join("session_s1"), vec![session_rec("s1", None), stage_meta]);

    let quar_meta = meta_rec("q", &big("quarantine-tail"));
    let quar_d = quar_meta.blobs()[0].digest.clone();
    write_log_records(data, &data.join(QUARANTINE_DIR).join("session_damage").join("cut_1"), vec![session_rec("s2", None), quar_meta]);

    let bak_meta = meta_rec("b", &big("sessions-backup-copy"));
    let bak_d = bak_meta.blobs()[0].digest.clone();
    write_log_records(data, &data.join("sessions-backup-cli-resume-20260724-0019").join("s3"), vec![session_rec("s3", None), bak_meta]);

    // Non-root busy/backup dirs (even containing a junction or unreadable entry) must never be walked or fail the pass.
    let outside = tempfile::tempdir().unwrap();
    for non_root in ["turn-worktree-snapshots-v1", "turn-snapshots", "read-snapshots", "backups", "deploy-backups", "skill-backups"] {
        let dir = data.join(non_root);
        std::fs::create_dir_all(&dir).unwrap();
        let _ = link_dir(outside.path(), &dir.join("linked-entry"));
    }

    let dead = publish_header_change(data, "dead-beside-protected");

    // With manifest.json and no complete.json, nothing at all is deleted.
    std::fs::create_dir_all(data.join("migration")).unwrap();
    std::fs::write(data.join(MANIFEST_PATH), b"{}").unwrap();
    let skipped = collect(data).unwrap();
    assert_eq!(skipped.skipped, Some(BlobReapSkip::MigrationIncomplete));
    assert_eq!(skipped.deleted_files, 0);
    assert!(blobs.path(&dead).is_file());

    // Once complete.json exists, `dead` is reclaimed while stage/quarantine/sessions-backup* blobs stay.
    std::fs::write(data.join(COMPLETE_PATH), b"{}").unwrap();
    let report = collect(data).unwrap();
    assert!(report.completed());
    assert_eq!(report.deleted_files, 1);
    assert!(!blobs.path(&dead).exists());
    for kept in [&stage_d, &quar_d, &bak_d] {
        assert!(blobs.path(kept).is_file(), "protected blob {kept} must stay");
    }
}

/// Creates a directory link: an NTFS junction on Windows (no privilege required), a symlink elsewhere.
fn link_dir(target: &Path, link: &Path) -> bool {
    #[cfg(windows)]
    {
        // `cmd /C mklink /J` rejects forward slashes in paths (e.g. from `STAGE_DIR = "migration/stage"`),
        // so rebuild both paths with Windows native separators first.
        let link: PathBuf = link.components().collect();
        let target: PathBuf = target.components().collect();
        std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(link).arg(target).output().is_ok_and(|o| o.status.success())
    }
    #[cfg(not(windows))]
    {
        std::os::unix::fs::symlink(target, link).is_ok()
    }
}

/// Any symlink or junction under a scanned root (`sessions/`, `sessions-rewrite/`, `migration/stage/`,
/// `quarantine/`, `sessions-backup*`) aborts the pass with a scan error and deletes nothing.
#[test]
fn a_symlink_or_junction_under_any_scanned_root_aborts_and_deletes_nothing() {
    let cases: [&[&str]; 5] = [
        &["sessions", "linked_session"],
        &[REWRITE_DIR, "s_rw", "old"],
        &[STAGE_DIR, "linked_stage"],
        &[QUARANTINE_DIR, "linked_quarantine"],
        &["sessions-backup-test", "linked_bak"],
    ];

    for parts in cases {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path();
        let blobs = BlobStore::new(data);

        // Real session folder stored outside `<D>`, linked into the scanned root.
        let external = tempfile::tempdir().unwrap();
        let live_meta = meta_rec("live", &big("external-linked-session"));
        let live_d = live_meta.blobs()[0].digest.clone();
        write_log_records(data, external.path(), vec![session_rec("ext", None), live_meta]);

        let dead_d = publish_header_change(data, "dead-beside-link");

        let mut link_path = data.to_path_buf();
        for part in parts {
            for seg in part.split('/') {
                link_path.push(seg);
            }
        }
        std::fs::create_dir_all(link_path.parent().unwrap()).unwrap();
        assert!(link_dir(external.path(), &link_path), "directory link must be created for {parts:?}");

        let err = collect(data).expect_err(&format!("linked entry under {parts:?} must abort scan"));
        assert!(matches!(err, BlobReapError::Scan(_)));
        assert!(blobs.path(&live_d).is_file(), "blob referenced through linked root {parts:?} must stay");
        assert!(blobs.path(&dead_d).is_file(), "aborted pass for {parts:?} must delete nothing");
    }
}

/// A blob with another name (link count > 1) is shared with whoever made that name: it stays, and stays when that name is gone.
#[test]
fn a_hard_linked_legacy_name_is_skipped() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path();
    let blobs = BlobStore::new(data);

    let d = publish_compaction_replacement(data, "legacy-hardlinked");
    let core_path = blobs.path(&d);
    let legacy_dir = data.join("prompt-attachments").join("sha256").join(&hex(&d)[..2]);
    std::fs::create_dir_all(&legacy_dir).unwrap();
    let legacy_path = legacy_dir.join(hex(&d));
    std::fs::hard_link(&core_path, &legacy_path).expect("hard_link supported in tempdir");

    let report = collect(data).unwrap();
    assert!(report.completed());
    assert_eq!(report.deleted_files, 0);
    assert_eq!(report.skipped_hardlinked, 1);
    assert!(core_path.is_file(), "hard-linked core name stays");
    assert!(legacy_path.is_file(), "legacy hard-linked name stays");

    std::fs::remove_file(&legacy_path).unwrap();
    assert_eq!(collect(data).unwrap().deleted_files, 0);
    assert!(core_path.is_file());
}

/// A record written during a collection that reuses an existing blob by dedupe (same bytes, old mtime)
/// is protected by the process-wide collection epoch; and a blob pinned before collection starts is
/// also never deleted.
#[test]
fn a_dedupe_hit_or_pinned_write_during_collection_is_never_deleted() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().to_path_buf();
    let blobs = BlobStore::new(&data);

    // Pre-existing unreferenced blob `dedupe_d` (would normally be reclaimed, old mtime unchanged on dedupe).
    let rec = meta_rec("reused", &big("dedupe-payload"));
    let dedupe_bytes = rec.blobs()[0].bytes.clone();
    let dedupe_d = publish_raw(&data, &dedupe_bytes);

    // Pre-existing unreferenced blob `pinned_d` held by an in-flight writer that pinned BEFORE collection began.
    let pinned_d = publish_header_change(&data, "pinned-before-scan");
    let _in_flight_pin = pin_digests([&pinned_d]);

    // Sibling unreferenced blob that should still be reclaimed.
    let dead_d = publish_header_change(&data, "truly-dead");

    struct DedupeHook {
        target_hex: String,
        blobs: BlobStore,
        bytes: Vec<u8>,
        fired: bool,
    }
    impl Hooks for DedupeHook {
        fn before_delete(&mut self, hex_name: &str) {
            if hex_name == self.target_hex && !self.fired {
                self.fired = true;
                // Simulate an in-process writer hitting dedupe on `dedupe_d` after the scan finished
                // and right before `remove_file`.
                let got = self.blobs.put_unlaned(&self.bytes, |_, _| panic!("dedupe hit must not republish")).unwrap();
                assert_eq!(hex(&got), self.target_hex);
            }
        }
    }

    let mut hook = DedupeHook { target_hex: hex(&dedupe_d).to_owned(), blobs: blobs.clone(), bytes: dedupe_bytes, fired: false };
    let ownership = MockOwnership::default();
    let report = collect_blobs_inner(&data, &ownership, &CancellationToken::new(), &mut hook).unwrap();
    assert!(hook.fired, "hook ran right before deleting dedupe_d");
    assert!(report.completed());
    assert_eq!(report.deleted_files, 1);
    assert_eq!(report.skipped_active, 2, "both dedupe hit and pre-scan pin are skipped");
    assert!(blobs.path(&dedupe_d).is_file(), "dedupe-reused blob survives collection");
    assert!(blobs.path(&pinned_d).is_file(), "in-flight pinned blob survives collection");
    assert!(!blobs.path(&dead_d).exists(), "unreferenced sibling is reclaimed");
}

/// Any scan failure aborts the pass and deletes nothing.
#[test]
fn a_failed_scan_deletes_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path();
    let blobs = BlobStore::new(data);

    let dead = publish_compaction_replacement(data, "must-survive-failed-scan");
    // A directory at a `log.000000` path cannot be opened/read as a regular log file on any OS.
    std::fs::create_dir_all(data.join("sessions").join("broken").join(log_name(0))).unwrap();

    let err = collect(data).expect_err("unreadable log entry must fail the scan");
    assert!(matches!(err, BlobReapError::Scan(_)));
    assert!(blobs.path(&dead).is_file(), "failed scan deletes nothing");
}

/// A collection cut midway (cancellation/crash during deletion) leaves only unreferenced files,
/// reports `!completed()`, and the next pass finishes reclaiming the rest while keeping live blobs.
#[test]
fn a_collection_cut_midway_leaves_only_unreferenced_files_and_resumes_cleanly() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path();
    let blobs = BlobStore::new(data);

    let kept_rec = meta_rec("live", &big("live-across-cut"));
    let kept_d = kept_rec.blobs()[0].digest.clone();
    write_log_records(data, &data.join("sessions").join("s_live"), vec![session_rec("s_live", None), kept_rec]);

    let dead = [publish_header_change(data, "cut-1"), publish_compaction_replacement(data, "cut-2"), publish_checkpoint_state(data, "cut-3", BTreeMap::new())];

    struct CutAfterOne {
        seen: AtomicUsize,
        cancel: CancellationToken,
    }
    impl Hooks for CutAfterOne {
        fn before_delete(&mut self, _hex: &str) {
            // Allow the 1st candidate to delete; cancel before the 2nd candidate deletes.
            if self.seen.fetch_add(1, Ordering::SeqCst) >= 1 {
                self.cancel.cancel();
            }
        }
    }

    let cancel = CancellationToken::new();
    let mut hook = CutAfterOne { seen: AtomicUsize::new(0), cancel: cancel.clone() };
    let ownership = MockOwnership::default();
    let first = collect_blobs_inner(data, &ownership, &cancel, &mut hook).unwrap();
    assert_eq!(first.skipped, Some(BlobReapSkip::Cancelled));
    assert!(!first.completed());
    assert_eq!(first.deleted_files, 1);
    assert!(blobs.path(&kept_d).is_file(), "live blob untouched");
    let remaining_dead = dead.iter().filter(|d| blobs.path(d).exists()).count();
    assert_eq!(remaining_dead, 2, "exactly 2 unreferenced blobs remain after cut");

    // Next pass resumes and finishes deleting the remaining 2 unreferenced blobs.
    let second = collect(data).unwrap();
    assert!(second.completed());
    assert_eq!(second.deleted_files, 2);
    for d in &dead {
        assert!(!blobs.path(d).exists(), "all unreferenced blobs gone after resume");
    }
    assert!(blobs.path(&kept_d).is_file(), "live blob still untouched");
}

/// A fenced ownership handle refuses collection and deletes nothing.
#[test]
fn fenced_ownership_deletes_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path();
    let blobs = BlobStore::new(data);
    let dead = publish_header_change(data, "fenced-dead");

    let ownership = MockOwnership::default();
    ownership.lose(FenceReason::LockFileReplaced);
    let report = collect_blobs_inner(data, &ownership, &CancellationToken::new(), &mut NoopHooks).unwrap();
    assert_eq!(report.skipped, Some(BlobReapSkip::OwnershipLost));
    assert_eq!(report.deleted_files, 0);
    assert!(blobs.path(&dead).is_file());
}

/// Chunk-boundary test: `checkpoint` and `sha256:<64 hex>` split directly across the 64 KiB read
/// boundary are still detected and traced.
#[test]
fn chunk_boundary_splits_never_miss_digests_or_checkpoint_marker() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path();
    let blobs = BlobStore::new(data);

    let mut set = serde_json::Map::new();
    set.insert("via_chunk_boundary".into(), json!(big("chunk-header-blob")));
    let header_val_bytes = serde_json::to_vec(&HeaderChange { set, unset: Vec::new(), patch: BTreeMap::new() }).unwrap();
    let header_val_d = publish_raw(data, &header_val_bytes);
    let mut header_blobs = BTreeMap::new();
    header_blobs.insert("cb".into(), body_blob(&header_val_bytes));
    let cp_d = publish_checkpoint_state(data, "chunk-cp", header_blobs);

    // Craft a log file where both `"checkpoint"` and `cp_d` straddle the 64 KiB chunk boundary.
    let dir = data.join("sessions").join("s_chunk");
    std::fs::create_dir_all(&dir).unwrap();
    let mut line = vec![b'a'; SCAN_CHUNK - 4];
    line.extend_from_slice(b"checkpoint");
    line.extend_from_slice(&vec![b'b'; SCAN_CHUNK - 25]);
    line.extend_from_slice(cp_d.as_str().as_bytes());
    line.push(b'\n');
    std::fs::write(dir.join(log_name(0)), line).unwrap();

    let report = collect(data).unwrap();
    assert!(report.completed());
    assert_eq!(report.deleted_files, 0);
    assert!(blobs.path(&cp_d).is_file(), "digest across chunk boundary kept");
    assert!(blobs.path(&header_val_d).is_file(), "header_blobs traced across chunk boundary");
}

/// Verifies `LogWriter` opens cleanly and re-reads a blob that survived a concurrent dedupe hit during collection.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn log_writer_concurrent_dedupe_append_survives_collection() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().to_path_buf();
    let store = Arc::new(open_index(&data));
    let blobs = BlobStore::new(&data);
    let ownership: Arc<dyn Ownership> = Arc::new(MockOwnership::default());
    let deps = WriterDeps { io: Arc::new(OsIo), blobs: blobs.clone(), ownership: ownership.clone(), index: store.clone() };

    let dir = data.join("sessions").join("s_live_dedupe");
    let (w, ack) = on_durability({
        let (dir, deps) = (dir.clone(), deps.clone());
        move |l| LogWriter::create(l, &dir, session_rec("s_live_dedupe", None), deps).unwrap()
    })
    .await;
    store.project(ack.projection).await.unwrap();
    drop(w);

    // Pre-seed an unreferenced strict slot blob on disk.
    let meta = meta_rec("shared", &big("shared-dedupe-slot"));
    let target = meta.blobs()[0].digest.clone();
    publish_raw(&data, &meta.blobs()[0].bytes);

    // Run `collect_blobs_inner`; inside `before_delete`, append `meta` through `LogWriter` on another thread.
    struct WriterDedupeHook {
        target_hex: String,
        dir: PathBuf,
        deps: WriterDeps,
        meta: Option<Encoded>,
        fired: bool,
    }
    impl Hooks for WriterDedupeHook {
        fn before_delete(&mut self, hex_name: &str) {
            if hex_name == self.target_hex && !self.fired {
                self.fired = true;
                let dir = self.dir.clone();
                let deps = self.deps.clone();
                let meta = self.meta.take().unwrap();
                let handle = std::thread::spawn(move || {
                    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                    rt.block_on(async move {
                        let opened = on_durability({
                            let (dir, blobs, idx) = (dir.clone(), deps.blobs.clone(), deps.index.clone());
                            move |l| open_log(l, &dir, &blobs, idx.as_ref() as &dyn LineageIndex).unwrap()
                        })
                        .await;
                        on_durability(move |l| {
                            let mut w = LogWriter::open(l, opened, deps).unwrap();
                            w.append_barrier(l, vec![meta]).unwrap();
                        })
                        .await;
                    });
                });
                handle.join().unwrap();
            }
        }
    }

    let mut hook = WriterDedupeHook { target_hex: hex(&target).to_owned(), dir: dir.clone(), deps: deps.clone(), meta: Some(meta), fired: false };
    let report = collect_blobs_inner(&data, ownership.as_ref(), &CancellationToken::new(), &mut hook).unwrap();
    assert!(hook.fired);
    assert!(report.completed());
    assert_eq!(report.deleted_files, 0);
    assert_eq!(report.skipped_active, 1);
    assert!(blobs.path(&target).is_file());

    // Confirm the session opens cleanly with no BodiesLost.
    let opened = on_durability({
        let (dir, blobs, idx) = (dir, blobs, store as Arc<dyn LineageIndex>);
        move |l| open_log(l, &dir, &blobs, idx.as_ref()).unwrap()
    })
    .await;
    assert!(opened.lost.is_none(), "session must open writable with no BodiesLost");
}

/// Exercises the real writer pins (`LogWriter::create`, `LogWriter::append`, and `PinGuard::drop`
/// across an active collection): a Phase 1 slot blob published BEFORE collection starts whose log frame
/// is only written AFTER the scan finishes survives collection; removing the pin in `log.rs` breaks this test.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn writer_pins_protect_blob_put_before_collection_whose_frame_lands_after_scan() {
    use std::sync::atomic::AtomicBool;

    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().to_path_buf();
    let store = Arc::new(open_index(&data));
    let blobs = BlobStore::new(&data);
    let ownership: Arc<dyn Ownership> = Arc::new(MockOwnership::default());

    struct CollectBeforeLogWrite {
        data: PathBuf,
        on_create_log: AtomicBool,
        create_report: std::sync::Mutex<Option<BlobReapReport>>,
    }

    struct TriggerFile {
        inner: Box<dyn LogFile>,
        data: PathBuf,
        armed: Arc<AtomicBool>,
        report_slot: Arc<std::sync::Mutex<Option<BlobReapReport>>>,
    }

    impl LogFile for TriggerFile {
        fn write_at(&mut self, offset: u64, bytes: &[u8]) -> io::Result<()> {
            // Blob was already put (put_lock released), log frame has NOT been written yet:
            // ONLY LogWriter::append's `_blob_pin` keeps the digest alive across this full collection pass.
            if self.armed.swap(false, Ordering::SeqCst) {
                let r = collect(&self.data).expect("collection succeeds");
                *self.report_slot.lock().unwrap() = Some(r);
            }
            self.inner.write_at(offset, bytes)
        }
        fn sync(&mut self) -> io::Result<()> {
            self.inner.sync()
        }
        fn truncate(&mut self, len: u64) -> io::Result<()> {
            self.inner.truncate(len)
        }
        fn size(&mut self) -> io::Result<u64> {
            self.inner.size()
        }
    }

    struct IoWithArc {
        inner: Arc<CollectBeforeLogWrite>,
        append_armed: Arc<AtomicBool>,
        append_slot: Arc<std::sync::Mutex<Option<BlobReapReport>>>,
    }

    impl WriterIo for IoWithArc {
        fn open_append(&self, path: &Path) -> io::Result<Box<dyn LogFile>> {
            Ok(Box::new(TriggerFile {
                inner: OsIo.open_append(path)?,
                data: self.inner.data.clone(),
                armed: self.append_armed.clone(),
                report_slot: self.append_slot.clone(),
            }))
        }

        fn publish(&self, path: &Path, bytes: &[u8]) -> Result<(), IoError> {
            let is_log = path.file_name().is_some_and(|n| is_log_file_name(&n.to_string_lossy()));
            // Blob was already put (put_lock released), `log.000000` is NOT on disk yet:
            // ONLY LogWriter::create's `_blob_pin` keeps the digest alive across this full collection pass.
            if is_log && self.inner.on_create_log.swap(false, Ordering::SeqCst) {
                let r = collect(&self.inner.data).expect("collection succeeds");
                *self.inner.create_report.lock().unwrap() = Some(r);
            }
            OsIo.publish(path, bytes)
        }
    }

    // 1. `LogWriter::create` pin.
    let dead_create = publish_header_change(&data, "dead-during-create");
    let create_rec = encoded(json!({
        "k": "session",
        "v": 2,
        "id": "s_pin",
        "log_id": LOG_ID,
        "header": {"inline": {"set": {"k": big("create-pin-slot")}, "unset": []}}
    }));
    let create_blob = create_rec.blobs()[0].digest.clone();

    let ctrl = Arc::new(CollectBeforeLogWrite { data: data.clone(), on_create_log: AtomicBool::new(true), create_report: std::sync::Mutex::new(None) });
    let append_armed = Arc::new(AtomicBool::new(false));
    let append_slot = Arc::new(std::sync::Mutex::new(None));
    let io: Arc<dyn WriterIo> = Arc::new(IoWithArc { inner: ctrl.clone(), append_armed: append_armed.clone(), append_slot: append_slot.clone() });
    let deps = WriterDeps { io, blobs: blobs.clone(), ownership: ownership.clone(), index: store.clone() };

    let dir = data.join("sessions").join("s_pin");
    let (mut w, ack) = on_durability({
        let (dir, deps) = (dir.clone(), deps.clone());
        move |l| LogWriter::create(l, &dir, create_rec, deps).unwrap()
    })
    .await;
    store.project(ack.projection).await.unwrap();

    let create_report = ctrl.create_report.lock().unwrap().take().expect("collection ran before create log publish");
    assert!(create_report.completed());
    assert_eq!(create_report.deleted_files, 1, "sibling unreferenced blob deleted");
    assert_eq!(create_report.skipped_active, 1, "LogWriter::create pin protected the newly put blob");
    assert!(!blobs.path(&dead_create).exists());
    assert!(blobs.path(&create_blob).is_file());

    // 2. `LogWriter::append` pin: blob put before collection, frame written only after collection finishes.
    let dead_append = publish_header_change(&data, "dead-during-append");
    let append_meta = meta_rec("k", &big("append-pin-slot"));
    let append_blob = append_meta.blobs()[0].digest.clone();
    append_armed.store(true, Ordering::SeqCst);

    let (w, ack) = on_durability(move |l| {
        let ack = w.append_barrier(l, vec![append_meta]).unwrap();
        (w, ack)
    })
    .await;
    store.project(ack.projection).await.unwrap();
    drop(w);

    let append_report = append_slot.lock().unwrap().take().expect("collection ran before append write_at");
    assert!(append_report.completed());
    assert_eq!(append_report.deleted_files, 1, "sibling unreferenced blob deleted");
    assert_eq!(append_report.skipped_active, 1, "LogWriter::append pin protected the newly put blob");
    assert!(!blobs.path(&dead_append).exists());
    assert!(blobs.path(&append_blob).is_file());

    // 3. `PinGuard::drop` between scan and delete: pin held across scan, then frame written and pin dropped
    //    before `sweep_blobs` checks the stripe -> `PinGuard::drop` records the digest in `protected`.
    let drop_meta = meta_rec("k", &big("pin-dropped-after-scan"));
    let drop_blob = drop_meta.blobs()[0].digest.clone();
    let pin = pin_digests([&drop_blob]);
    publish_raw(&data, &drop_meta.blobs()[0].bytes);

    struct DropPinAfterScan {
        pin: Option<PinGuard>,
        fired: bool,
    }
    impl Hooks for DropPinAfterScan {
        fn after_scan(&mut self) {
            self.fired = true;
            drop(self.pin.take());
        }
    }

    let mut hook = DropPinAfterScan { pin: Some(pin), fired: false };
    let drop_report = collect_blobs_inner(&data, ownership.as_ref(), &CancellationToken::new(), &mut hook).unwrap();
    assert!(hook.fired);
    assert!(drop_report.completed());
    assert_eq!(drop_report.deleted_files, 0);
    assert_eq!(drop_report.skipped_active, 1, "PinGuard::drop marks active epoch protected set");
    assert!(blobs.path(&drop_blob).is_file());

    // Session opens cleanly with no BodiesLost for both create and append blobs.
    let opened = on_durability({
        let (dir, blobs, idx) = (dir, blobs, store as Arc<dyn LineageIndex>);
        move |l| open_log(l, &dir, &blobs, idx.as_ref()).unwrap()
    })
    .await;
    assert!(opened.lost.is_none(), "session must open writable with no BodiesLost");
}

/// A sensitive rewrite or damage repair overlapping the start of collection OR executing mid-scan
/// aborts collection with `BlobReapSkip::ConcurrentMutation` and deletes nothing.
#[test]
fn a_concurrent_rewrite_or_repair_aborts_collection_with_concurrent_mutation() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path();
    let blobs = BlobStore::new(data);

    let live_meta = meta_rec("secret", &big("rewrite-overlap"));
    write_log_records(data, &data.join("sessions").join("s_mut"), vec![session_rec("s_mut", None), live_meta]);
    let dead = publish_header_change(data, "dead-during-concurrent-mutation");

    // 1. Rewrite already active when collection starts (`log_rewrite::plan_with` holds `LayoutMutationGuard`).
    let mut during_plan: Option<BlobReapReport> = None;
    let planned = log_rewrite::plan_with_intent_hook_for_test(
        data,
        "s_mut",
        &OsIo,
        &blobs,
        &mut |record: &Record| match record {
            Record::Meta(_) => Some(Record::Meta(crate::schema::record::MetaRecord {
                op: None,
                change: Slot::Inline(HeaderChange {
                    set: [("secret".to_owned(), json!("[redacted]"))].into_iter().collect(),
                    unset: Vec::new(),
                    patch: BTreeMap::new(),
                }),
            })),
            _ => None,
        },
        &mut || {
            during_plan = Some(collect(data).expect("returns ConcurrentMutation skip, not Err"));
        },
    )
    .unwrap();
    assert!(planned);
    let report = during_plan.expect("intent hook ran");
    assert_eq!(report.skipped, Some(BlobReapSkip::ConcurrentMutation));
    assert_eq!(report.deleted_files, 0);
    assert!(blobs.path(&dead).is_file());

    // 2. A layout mutation (rewrite/repair) begins and finishes mid-scan -> detected via `layout_seq`.
    struct MidScanMutation {
        fired: bool,
    }
    impl Hooks for MidScanMutation {
        fn on_scan_file(&mut self) {
            if !self.fired {
                self.fired = true;
                let guard = layout_mutation();
                drop(guard);
            }
        }
    }

    let mut hook = MidScanMutation { fired: false };
    let ownership = MockOwnership::default();
    let mid_report = collect_blobs_inner(data, &ownership, &CancellationToken::new(), &mut hook).unwrap();
    assert!(hook.fired);
    assert_eq!(mid_report.skipped, Some(BlobReapSkip::ConcurrentMutation));
    assert_eq!(mid_report.deleted_files, 0);
    assert!(blobs.path(&dead).is_file());
}

/// Ownership lost after the scan finishes (before sweeping or right before unlinking) aborts with
/// `BlobReapSkip::OwnershipLost` and deletes nothing.
#[test]
fn ownership_lost_between_scan_and_delete_deletes_nothing() {
    // 1. Ownership lost immediately after scan (`Hooks::after_scan`), before `sweep_blobs` unlinks anything.
    {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path();
        let blobs = BlobStore::new(data);
        let dead = publish_header_change(data, "dead-after-scan-fence");

        let ownership = Arc::new(MockOwnership::default());
        struct LoseAfterScan {
            ownership: Arc<MockOwnership>,
            fired: bool,
        }
        impl Hooks for LoseAfterScan {
            fn after_scan(&mut self) {
                self.fired = true;
                self.ownership.lose(FenceReason::LockFileReplaced);
            }
        }

        let mut hook = LoseAfterScan { ownership: ownership.clone(), fired: false };
        let report = collect_blobs_inner(data, ownership.as_ref(), &CancellationToken::new(), &mut hook).unwrap();
        assert!(hook.fired);
        assert_eq!(report.skipped, Some(BlobReapSkip::OwnershipLost));
        assert_eq!(report.deleted_files, 0);
        assert!(blobs.path(&dead).is_file());
    }

    // 2. Ownership lost right before `remove_file` (`Hooks::before_delete`).
    {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path();
        let blobs = BlobStore::new(data);
        let dead = publish_header_change(data, "dead-before-delete-fence");

        let ownership = Arc::new(MockOwnership::default());
        struct LoseBeforeDelete {
            ownership: Arc<MockOwnership>,
            fired: bool,
        }
        impl Hooks for LoseBeforeDelete {
            fn before_delete(&mut self, _hex: &str) {
                self.fired = true;
                self.ownership.lose(FenceReason::LockLost);
            }
        }

        let mut hook = LoseBeforeDelete { ownership: ownership.clone(), fired: false };
        let report = collect_blobs_inner(data, ownership.as_ref(), &CancellationToken::new(), &mut hook).unwrap();
        assert!(hook.fired);
        assert_eq!(report.skipped, Some(BlobReapSkip::OwnershipLost));
        assert_eq!(report.deleted_files, 0);
        assert!(blobs.path(&dead).is_file());
    }
}

/// Renaming a reclaimed blob to a non-hex `.gc-<16 hex>` tombstone before unlinking frees the
/// digest filename immediately even when a handle to the old file is still open (avoiding
/// Windows `STATUS_DELETE_PENDING` / `ERROR_ACCESS_DENIED` on an immediate re-put), and a later
/// pass removes any leftover tombstone while ignoring it as a blob candidate.
#[test]
fn put_of_reclaimed_digest_succeeds_while_old_handle_is_still_open() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path();
    let blobs = BlobStore::new(data);

    let meta = meta_rec("k", &big("reput-while-old-handle-open"));
    let bytes = meta.blobs()[0].bytes.clone();
    let digest = publish_raw(data, &bytes);
    let blob_path = blobs.path(&digest);

    // Hold an open handle on the blob across collection and re-put.
    let held = File::open(&blob_path).expect("open old blob handle");

    let report = collect(data).unwrap();
    assert!(report.completed());
    assert_eq!(report.deleted_files, 1);
    assert!(!blob_path.exists(), "digest filename must be free immediately after rename-to-tombstone");

    // While `held` is still open, publishing the exact same digest must succeed cleanly.
    let reput = blobs.put_unlaned(&bytes, |p, b| OsIo.publish(p, b)).expect("re-put of reclaimed digest must succeed while old handle is open");
    assert_eq!(reput, digest);
    assert_eq!(blobs.read_unlaned(&digest).unwrap(), bytes);
    drop(held);

    // Reference `digest` in a log and plant a leftover tombstone in the same shard folder:
    // the next pass must remove the tombstone without counting it as a blob or touching `digest`.
    write_log_records(data, &data.join("sessions").join("s_tomb"), vec![session_rec("s_tomb", None), meta]);
    let leftover = blob_path.parent().unwrap().join(".gc-0123456789abcdef");
    std::fs::write(&leftover, b"crash-leftover-tombstone").unwrap();

    let cleanup = collect(data).unwrap();
    assert!(cleanup.completed());
    assert_eq!(cleanup.deleted_files, 0);
    assert_eq!(cleanup.skipped_non_slot, 0);
    assert!(!leftover.exists(), "later pass removes leftover tombstone");
    assert!(blob_path.is_file(), "re-put live blob remains intact");
}

/// A transient `publish_file` temp file (`.log.NNNNNN.tmp-<16 hex>`) vanishing between `read_dir`
/// listing and file-type inspection does not fail collection because scanning uses `DirEntry::file_type`
/// instead of a second `symlink_metadata` lookup.
#[test]
fn a_vanished_temp_file_during_sessions_scan_does_not_fail_collection() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path();
    let blobs = BlobStore::new(data);

    let live_meta = meta_rec("live", &big("live-beside-tmp"));
    let live_d = live_meta.blobs()[0].digest.clone();
    let session_dir = data.join("sessions").join("s_tmp");
    write_log_records(data, &session_dir, vec![session_rec("s_tmp", None), live_meta]);

    let tmp_file = session_dir.join(".log.000001.tmp-0123456789abcdef");
    std::fs::write(&tmp_file, b"in-flight-publish").unwrap();
    let dead_d = publish_header_change(data, "dead-beside-vanishing-tmp");

    struct RemoveTmpBeforeTypeCheck {
        target: PathBuf,
        removed: bool,
    }
    impl Hooks for RemoveTmpBeforeTypeCheck {
        fn before_entry_type(&mut self, path: &Path) {
            if path == self.target {
                std::fs::remove_file(path).expect("remove tmp file between read_dir and file_type");
                self.removed = true;
            }
        }
    }

    let ownership = MockOwnership::default();
    let mut hook = RemoveTmpBeforeTypeCheck { target: tmp_file, removed: false };
    let report = collect_blobs_inner(data, &ownership, &CancellationToken::new(), &mut hook).unwrap();
    assert!(hook.removed, "hook must have removed the tmp entry before file_type()");
    assert!(report.completed());
    assert_eq!(report.deleted_files, 1);
    assert!(blobs.path(&live_d).is_file());
    assert!(!blobs.path(&dead_d).exists());
}

/// A file somebody gave stays though its bytes are a slot's and no log names it as one: while a message names it by its bare
/// digest, while it is marked as given, and while anything kept of attachments names it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_given_file_with_a_slots_bytes_stays() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().to_path_buf();
    let blobs = BlobStore::new(&data);
    let slot = |tag: &str| serde_json::to_vec(&json!({"set": {"k": big(tag)}, "unset": []})).unwrap();
    let marked = {
        let (blobs, bytes) = (blobs.clone(), slot("marked"));
        publish_raw(&data, &bytes);
        on_durability(move |lane| blobs.put(lane, &bytes).unwrap()).await
    };
    let [named, copied, picked] = ["named", "copied", "picked"].map(|tag| publish_raw(&data, &slot(tag)));
    let dir = data.join("sessions").join("s1");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(log_name(0)), format!("{{\"attachmentRef\":\"{}\"}}\n", hex(&named))).unwrap();
    let attachments = data.join("prompt-attachments");
    std::fs::create_dir_all(attachments.join("files").join(hex(&copied))).unwrap();
    std::fs::create_dir_all(attachments.join("origins").join(hex(&picked))).unwrap();
    let dead = publish_raw(&data, &slot("dead"));

    let report = collect(&data).unwrap();
    assert_eq!((report.skipped, report.deleted_files), (None, 1));
    assert!(!blobs.path(&dead).exists());
    for kept in [&marked, &named, &copied, &picked] {
        assert!(blobs.path(kept).is_file(), "{kept}");
    }
}

/// Once a session is removed, all its log wrote goes: its header, which no shape tells, and the values its checkpoints kept
/// beside them. What another session names stays until that one goes. A line of the proof cut short by a crash is none.
#[test]
fn all_slots_of_a_removed_session_go_with_it() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path();
    let blobs = BlobStore::new(data);
    let header = |id: &str, title: &str| encoded(json!({"k":"session","v":2,"id":id,"log_id":LOG_ID,"header":{"inline":{"title":big(title)}}}));
    let catalog = serde_json::to_vec(&json!([{ "name": big("catalog") }])).unwrap();
    let catalog_d = publish_raw(data, &catalog);
    let state_d = publish_checkpoint_state(data, "state", BTreeMap::from([("tools".to_owned(), body_blob(&catalog))]));
    let state = std::fs::read(blobs.path(&state_d)).unwrap();
    let checkpoint = || Encoded::new(Record::Checkpoint(crate::schema::record::CheckpointRecord { state: Slot::Blob(body_blob(&state)) }), Vec::new()).unwrap();
    let (own, shared) = (header("s1", "own"), meta_rec("k", &big("shared")));
    let own_d = own.blobs()[0].digest.clone();
    let shared_d = shared.blobs()[0].digest.clone();
    write_log_records(data, &data.join("sessions").join("s1"), vec![own, meta_rec("k", &big("shared")), checkpoint()]);
    let mut proof = std::fs::OpenOptions::new().append(true).open(data.join(crate::schema::migration::WRITTEN_BLOBS_PATH)).unwrap();
    std::io::Write::write_all(&mut proof, &hex(&shared_d).as_bytes()[..20]).unwrap();
    drop(proof);
    let cut = publish_header_change(data, "beside a line cut short");
    write_log_records(data, &data.join("sessions").join("s2"), vec![session_rec("s2", None), shared, checkpoint()]);
    let there = || [&own_d, &shared_d, &state_d, &catalog_d].map(|digest| blobs.path(digest).is_file());
    for (id, left) in [("s1", [false, true, true, true]), ("s2", [false; 4])] {
        std::fs::remove_dir_all(data.join("sessions").join(id)).unwrap();
        assert!(collect(data).unwrap().completed());
        assert_eq!(there(), left, "{id}");
    }
    assert!(blobs.path(&cut).is_file());
}

/// A session removed while the logs are read ends no pass: agents come and go all the time a large store is read.
#[test]
fn a_session_removed_during_the_scan_does_not_end_the_pass() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path();
    let blobs = BlobStore::new(data);
    let (live, gone) = (meta_rec("live", &big("live")), meta_rec("gone", &big("gone")));
    let (live_d, gone_d) = (live.blobs()[0].digest.clone(), gone.blobs()[0].digest.clone());
    write_log_records(data, &data.join("sessions").join("s_live"), vec![session_rec("s_live", None), live]);
    let going = data.join("sessions").join("s_gone");
    write_log_records(data, &going, vec![session_rec("s_gone", None), gone]);

    struct RemoveSession(PathBuf);
    impl Hooks for RemoveSession {
        fn before_entry_type(&mut self, path: &Path) {
            if path == self.0 {
                std::fs::remove_dir_all(path).unwrap();
            }
        }
    }
    let hook = &mut RemoveSession(going);
    let report = collect_blobs_inner(data, &MockOwnership::default(), &CancellationToken::new(), hook).unwrap();
    assert!(report.completed());
    assert!(blobs.path(&live_d).is_file() && !blobs.path(&gone_d).exists());
}
