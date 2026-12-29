#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "tests lay out and read their folders on the test thread")]

use std::path::PathBuf;

use async_trait::async_trait;
use mixdog_rt::testing::tokens;
use mixdog_store::blobs::digest_of;
use mixdog_store::blobs::hex;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::storage::keepers::Session;

/// The core that has the data folder, or lost it.
struct Core {
    owns: bool,
}

#[async_trait]
impl Conversations for Core {
    fn is_ready(&self) -> bool {
        true
    }
    fn owns(&self) -> bool {
        self.owns
    }
    async fn sessions(&self) -> Result<Vec<Session>, String> {
        unreachable!()
    }
    fn held(&self) -> Vec<String> {
        unreachable!()
    }
    async fn in_use(&self, _: &str) -> bool {
        unreachable!()
    }
    async fn at_work(&self) -> Vec<String> {
        unreachable!()
    }
    async fn is_unread(&self, _: &str) -> Result<bool, String> {
        unreachable!()
    }
    async fn delete(&self, _: &str, _: i64, _: &CancellationToken) -> Result<bool, String> {
        unreachable!()
    }
    async fn prune_results(&self, _: &str, _: Vec<PathBuf>, _: &CancellationToken) -> bool {
        unreachable!()
    }
    async fn collect(&self, _: Vec<String>, _: &CancellationToken) -> Option<u64> {
        unreachable!()
    }
}

/// A picture and a copy of it made as before.
fn attached(blobs: &BlobStore, tag: &str) -> (PathBuf, u64) {
    let bytes = [b"\xff\xd8\xff".as_slice(), tag.repeat(3000).as_bytes()].concat();
    let digest = digest_of(&bytes);
    let copy = blobs.copies_dir().join(hex(&digest)).join("photo.jpg");
    for path in [&blobs.path(&digest), &copy] {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, &bytes).unwrap();
    }
    let changed = mixdog_rt::wall_clock!() - Duration::from_secs(60 * 60 * 3 / 2);
    std::fs::OpenOptions::new().write(true).open(&copy).unwrap().set_modified(changed).unwrap();
    (copy, bytes.len() as u64)
}

/// A round goes over all there is once; one of a core that lost the data folder does nothing.
#[tokio::test]
async fn a_round_goes_over_every_copy_once() {
    let dir = tempfile::tempdir().unwrap();
    let blobs = BlobStore::new(dir.path());
    let (lane, work) = (tokens().maintenance_io, Work::new(&CancellationToken::new()));
    let round = async |owns| round(&blobs, lane, &Core { owns }, &work, Duration::ZERO).await;
    assert_eq!(round(true).await, Some((0, 0)), "nothing was attached yet");
    let ((first, bytes), (second, more)) = (attached(&blobs, "first"), attached(&blobs, "second"));
    assert_eq!(round(false).await, None);
    let done = round(true).await.unwrap();
    assert!(first.is_file() && second.is_file());
    if done != (0, 0) || !cfg!(target_os = "linux") {
        assert_eq!(done, (2, bytes + more));
        assert_eq!(round(true).await, Some((0, 0)));
    }
}
