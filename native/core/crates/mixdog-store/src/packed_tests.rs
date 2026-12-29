#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "tests lay out and read their folders on the test thread")]

use mixdog_rt::CancellationToken;
use mixdog_rt::LaneToken;
use mixdog_rt::testing::tokens;

use super::*;

const OLD: Duration = Duration::from_secs(3 * 24 * 60 * 60);

fn older(path: PathBuf, bytes: &[u8], ago: Duration) -> PathBuf {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, bytes).unwrap();
    std::fs::OpenOptions::new().write(true).open(&path).unwrap().set_modified(mixdog_rt::wall_clock!() - ago).unwrap();
    path
}

async fn pass(data: &Path) -> Packed {
    let data = data.to_path_buf();
    let job = move |lane: &InLane<MaintenanceIo>| {
        let mut round = Round::begin(lane, &data, vec![data.join("files"), data.join("gone")]);
        let packed = round.turn(lane, Instant::now() + OLD);
        assert!(round.is_done() || packed.unsupported);
        packed
    };
    tokens().maintenance_io.submit(&CancellationToken::new(), job).expect("lane").await.expect("job ran")
}

fn taken(path: &Path) -> u64 {
    crate::blob_gc::windows_links_and_disk_bytes(&std::fs::File::open(path).unwrap()).unwrap().1
}

/// What was written once takes less room and reads as it was, under each of its names; the rest stays, and a second pass finds
/// nothing. One that is written to after all holds what was written.
#[tokio::test(flavor = "current_thread")]
async fn what_is_only_read_takes_less_room_and_reads_the_same() {
    let dir = tempfile::tempdir().unwrap();
    let text = "a tool said this, and this once more. ".repeat(5000).into_bytes();
    let picture = [b"\x89PNG".as_slice(), &text].concat();
    let at = |name: &str| dir.path().join("files").join(name);
    let (old, deep) = (older(at("old"), &text, OLD), older(at("deep/er/one"), &text, OLD));
    std::fs::hard_link(&old, at("other name")).unwrap();
    let stay = [older(at("new"), &text, Duration::ZERO), older(at("picture"), &picture, OLD), older(at("small"), b"few", OLD)];
    let refused = older(at("refused"), &text, OLD);
    mixdog_statefile::unlaned::refuse_writes(&refused).unwrap();
    let before = (taken(&old), std::fs::metadata(&old).unwrap().modified().unwrap());
    let packed = pass(dir.path()).await;
    if packed.unsupported {
        return;
    }
    assert_eq!(packed, Packed { files: 2, freed: 2 * (before.0 - taken(&old)), unsupported: false });
    assert!(taken(&old) < before.0 / 2 && taken(&deep) < before.0 / 2);
    assert_eq!(std::fs::metadata(&old).unwrap().modified().unwrap(), before.1);
    for path in [&old, &at("other name"), &deep, &refused, &stay[0]] {
        assert_eq!(std::fs::read(path).unwrap(), text);
    }
    assert!(stay.iter().chain([&refused]).all(|path| taken(path) >= std::fs::metadata(path).unwrap().len() / 4096 * 4096));
    assert_eq!(pass(dir.path()).await, Packed::default());
    std::io::Write::write_all(&mut std::fs::OpenOptions::new().append(true).open(&deep).unwrap(), b"more").unwrap();
    assert_eq!(std::fs::read(&deep).unwrap(), [&text[..], b"more"].concat());
}

/// What does not get smaller is read and packed once: a later pass knows it by its name, until it is gone.
#[tokio::test(flavor = "current_thread")]
async fn what_does_not_get_smaller_is_tried_once() {
    let dir = tempfile::tempdir().unwrap();
    let text = "a tool said this, and this once more. ".repeat(1000).into_bytes();
    let archive: Vec<u8> = std::iter::repeat_with(rand::random).take(40_000).collect();
    let at = |name: &str| dir.path().join("files").join(name);
    let tried = [older(at("archive"), &archive, OLD), older(at("picture"), &[b"\x89PNG".as_slice(), &text].concat(), OLD)];
    let packed = pass(dir.path()).await;
    if packed.unsupported {
        return;
    }
    assert_eq!(packed, Packed::default());
    // Bytes that would get smaller tell whether a pass looks at them.
    tried.iter().for_each(|path| drop(older(path.clone(), &text, OLD)));
    assert_eq!(pass(dir.path()).await, Packed::default());
    std::fs::remove_file(&tried[0]).unwrap();
    assert_eq!(pass(dir.path()).await, Packed::default());
    older(tried[0].clone(), &text, OLD);
    assert_eq!(pass(dir.path()).await.files, 1);
}

/// A pass that is cut short leaves what it found: the next one does not try it again.
#[tokio::test(flavor = "current_thread")]
async fn a_pass_cut_short_keeps_what_it_found() {
    let dir = tempfile::tempdir().unwrap();
    let text = "a tool said this, and this once more. ".repeat(1000).into_bytes();
    let archive: Vec<u8> = std::iter::repeat_with(rand::random).take(40_000).collect();
    let path = older(dir.path().join("files").join("archive"), &archive, OLD);
    let (data, first) = (dir.path().to_path_buf(), path.clone());
    let job = move |lane: &InLane<MaintenanceIo>| {
        let mut round = Round::begin(lane, &data, vec![data.join("files"), first]);
        let packed = round.turn(lane, Instant::now());
        assert!(!round.is_done());
        packed
    };
    let packed = tokens().maintenance_io.submit(&CancellationToken::new(), job).expect("lane").await.expect("job ran");
    if packed.unsupported {
        return;
    }
    older(path, &text, OLD);
    assert_eq!(pass(dir.path()).await, Packed::default());
}

/// A tool result that is used again is young again and stays packed.
#[tokio::test(flavor = "current_thread")]
async fn a_result_used_again_stays_packed() {
    let dir = tempfile::tempdir().unwrap();
    let text = "a tool said this, and this once more. ".repeat(5000).into_bytes();
    let path = older(dir.path().join("files/result.txt"), &text, OLD);
    if pass(dir.path()).await.unsupported {
        return;
    }
    let (before, target) = (taken(&path), path.clone());
    assert!(before < text.len() as u64 / 2);
    let sha256 = crate::blobs::hex(&crate::blobs::digest_of(&text)).to_owned();
    let job = move |lane: &InLane<mixdog_rt::DurabilityIo>| crate::tool_results::keep(lane, &target, &sha256, &text);
    assert!(tokens().durability_io.submit(&CancellationToken::new(), job).expect("lane").await.expect("job ran"));
    assert_eq!(taken(&path), before);
    assert!(!is_settled(std::fs::metadata(&path).unwrap().modified().unwrap()));
}
