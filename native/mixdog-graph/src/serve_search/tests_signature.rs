use super::test_support::request;
use super::*;

#[test]
fn journal_sync_evicts_changed_signatures_and_metadata() {
    let serial = u32::MAX - 17;
    let file_id = u64::MAX - 19;
    let path = PathBuf::from(format!("mixdog-journal-eviction-{file_id}"));
    let identity = crate::serve_search_usn::FileIdentity { volume: serial, file_id };
    let shard = content_signature_shard(&path);
    lock_recover(&raw_content_signature_cache()[shard])
        .insert(path.clone(), ContentSignatureEntry { size: 1, modified_ns: 1, identity: Some(identity), persisted: true, signature: TrigramSignature::new() });
    lock_recover(&file_metadata_cache()[shard]).insert(path.clone(), FileMetadataEntry { size: 1, modified_ns: 1, mtime_ms: 1, identity: Some(identity) });
    apply_content_signature_journal_sync(crate::serve_search_usn::SyncResult {
        trusted: true,
        volume_serial: Some(serial),
        changed: HashSet::from([file_id]),
        parents: HashSet::new(),
    });
    assert!(!lock_recover(&raw_content_signature_cache()[shard]).contains_key(&path));
    assert!(!lock_recover(&file_metadata_cache()[shard]).contains_key(&path));
    lock_recover(trusted_usn_volumes()).remove(&serial);
}

#[test]
fn binary_signature_payload_stays_within_the_memory_budget() {
    assert_eq!(CONTENT_SIGNATURE_WORDS * std::mem::size_of::<u64>() * 2, 4096);
    assert!(CONTENT_SIGNATURE_WORDS * std::mem::size_of::<u64>() * 2 * CONTENT_SIGNATURE_CACHE_MAX <= 64 * 1024 * 1024);
    let mut bytes = std::io::Cursor::new(Vec::new());
    bytes.write_all(&(u128::MAX - 7).to_le_bytes()).unwrap();
    bytes.set_position(0);
    assert_eq!(read_snapshot_u128(&mut bytes).unwrap(), u128::MAX - 7);
}

#[test]
fn trusted_cached_signature_is_reused_without_rebuilding() {
    let serial = u32::MAX - 31;
    let file_id = u64::MAX - 37;
    let path = PathBuf::from(format!("mixdog-signature-reuse-{file_id}"));
    let mut signature = TrigramSignature::new();
    signature.push(b"prefix needle suffix");
    signature.complete = true;
    let shard = content_signature_shard(&path);
    lock_recover(&raw_content_signature_cache()[shard]).insert(
        path.clone(),
        ContentSignatureEntry {
            size: 1,
            modified_ns: 1,
            identity: Some(crate::serve_search_usn::FileIdentity { volume: serial, file_id }),
            persisted: false,
            signature,
        },
    );
    let trust = TrustSnapshot { usn_volumes: Arc::new(HashSet::from([serial])), watch_roots: Arc::new(Vec::new()) };
    let present = b"needle".windows(3).map(|window| trigram_bits(window[0], window[1], window[2])).collect::<Vec<_>>();
    assert_eq!(cached_signature_state(&path, &[present], false, &trust), CachedSignatureState::Reusable);
    lock_recover(&raw_content_signature_cache()[shard]).remove(&path);
}

#[test]
fn exact_watcher_invalidation_does_not_scan_or_remove_siblings() {
    let changed = PathBuf::from("src/change.rs");
    let sibling = PathBuf::from("src/change.rs.backup");
    for path in [&changed, &sibling] {
        lock_recover(&raw_content_signature_cache()[content_signature_shard(path)])
            .insert(path.clone(), ContentSignatureEntry { size: 1, modified_ns: 1, identity: None, persisted: false, signature: TrigramSignature::new() });
    }
    invalidate_content_signatures(std::slice::from_ref(&changed), false);
    assert!(!lock_recover(&raw_content_signature_cache()[content_signature_shard(&changed)]).contains_key(&changed));
    assert!(lock_recover(&raw_content_signature_cache()[content_signature_shard(&sibling)]).contains_key(&sibling));
    lock_recover(&raw_content_signature_cache()[content_signature_shard(&sibling)]).remove(&sibling);
}

#[test]
fn trigram_signature_only_excludes_impossible_literal_patterns() {
    let mut signature = TrigramSignature::new();
    signature.push(b"prefix needle suffix");
    signature.complete = true;
    let present = b"needle".windows(3).map(|window| trigram_bits(window[0], window[1], window[2])).collect::<Vec<_>>();
    let absent = b"definitely-absent".windows(3).map(|window| trigram_bits(window[0], window[1], window[2])).collect::<Vec<_>>();
    assert!(!signature_excludes_requirements(&signature, &[present], false));
    assert!(signature_excludes_requirements(&signature, &[absent], false));
    let folded = b"NEEDLE"
        .windows(3)
        .map(|window| trigram_bits(window[0].to_ascii_lowercase(), window[1].to_ascii_lowercase(), window[2].to_ascii_lowercase()))
        .collect::<Vec<_>>();
    assert!(!signature_excludes_requirements(&signature, &[folded], true));
}

#[test]
fn literal_prefilter_accepts_utf8_and_extracts_mandatory_regex_runs() {
    let utf8 = parse_args(&request(&["-F", "-e", "한글", "."], 10).args).unwrap();
    assert!(utf8.literal_trigrams.is_some());

    let regex = parse_args(&request(&["-e", "log.*Error", "."], 10).args).unwrap();
    assert!(regex.literal_trigrams.is_some());
    assert_eq!(mandatory_regex_literal("log.*Error").unwrap(), b"Error");
    assert!(mandatory_regex_literal("(optional)?required").is_none());

    let utf8_folded = parse_args(&request(&["-i", "-F", "-e", "한글", "."], 10).args).unwrap();
    assert!(utf8_folded.literal_trigrams.is_none());
}

#[test]
fn signature_entry_writer_round_trips_trusted_entries_and_skips_untrusted_ones() {
    let mut signature = TrigramSignature::new();
    signature.push(b"prefix needle suffix");
    signature.complete = true;
    let identity = crate::serve_search_usn::FileIdentity { volume: 7, file_id: 99 };
    let entry = ContentSignatureEntry { size: 12, modified_ns: 34, identity: Some(identity), persisted: false, signature };
    let path = Path::new("src/pinned.rs");

    let mut bytes = Vec::new();
    assert!(write_signature_entry(&mut bytes, path, &entry, &HashSet::from([7])).unwrap());
    let (read_path, read_entry) = read_signature_entry(&mut bytes.as_slice()).unwrap();
    assert_eq!(read_path, path);
    assert_eq!((read_entry.size, read_entry.modified_ns, read_entry.identity), (12, 34, Some(identity)));
    assert_eq!(read_entry.signature.bits, entry.signature.bits);
    assert_eq!(read_entry.signature.folded_bits, entry.signature.folded_bits);

    let mut skipped = Vec::new();
    assert!(!write_signature_entry(&mut skipped, path, &entry, &HashSet::from([8])).unwrap());
    assert!(skipped.is_empty());
}

static FILE_METADATA_CACHE_TEST_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn file_metadata_cache_caps_entries_per_shard() {
    let _guard = lock_recover(&FILE_METADATA_CACHE_TEST_LOCK);
    let shard = 0usize;
    let total = FILE_METADATA_CACHE_MAX_PER_SHARD + 64;
    let mut inserted = Vec::with_capacity(total);
    for i in 0..total {
        let path = PathBuf::from(format!("mixdog-meta-cap-{i}"));
        insert_file_metadata_entry(shard, path.clone(), FileMetadataEntry { size: i as u64, modified_ns: i as u128, mtime_ms: i as u128, identity: None });
        inserted.push(path);
    }
    let len = lock_recover(&file_metadata_cache()[shard]).len();
    assert_eq!(len, FILE_METADATA_CACHE_MAX_PER_SHARD);
    let mut cache = lock_recover(&file_metadata_cache()[shard]);
    for path in inserted {
        cache.remove(&path);
    }
}

#[test]
fn release_caches_clears_file_metadata_cache() {
    let _guard = lock_recover(&FILE_METADATA_CACHE_TEST_LOCK);
    let path = PathBuf::from("mixdog-release-caches-meta-test");
    let shard = content_signature_shard(&path);
    insert_file_metadata_entry(shard, path.clone(), FileMetadataEntry { size: 7, modified_ns: 7_000_000, mtime_ms: 7, identity: None });
    assert!(lock_recover(&file_metadata_cache()[shard]).contains_key(&path));

    let store = FileListStore::new();
    store.clear_in_memory_caches();

    assert!(!lock_recover(&file_metadata_cache()[shard]).contains_key(&path));
}
