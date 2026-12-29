#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "tests lay out and read their folders on the test thread")]

use mixdog_rt::CancellationToken;
use mixdog_rt::LaneToken;
use mixdog_rt::testing::tokens;

use super::*;
use crate::blobs::hex;

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// A store whose copies were all made as before: files of their own.
struct Rig {
    _dir: tempfile::TempDir,
    blobs: BlobStore,
}

impl Rig {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        Self { blobs: BlobStore::new(dir.path()), _dir: dir }
    }

    fn put(&self, bytes: &[u8], access: Access) -> Digest {
        self.blobs.put_unlaned(bytes, |path, bytes| crate::fsio::publish_file_with(path, bytes, access)).unwrap()
    }

    fn copy(&self, digest: &Digest, name: &str) -> PathBuf {
        self.blobs.copies_dir().join(hex(digest)).join(name)
    }

    /// A copy with `bytes`, last changed `ago`.
    fn older(&self, digest: &Digest, name: &str, bytes: &[u8], ago: Duration) -> PathBuf {
        let copy = self.copy(digest, name);
        std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
        std::fs::write(&copy, bytes).unwrap();
        let changed = mixdog_rt::wall_clock!() - ago;
        std::fs::OpenOptions::new().write(true).open(&copy).unwrap().set_modified(changed).unwrap();
        copy
    }

    async fn on<R: Send + 'static>(&self, job: impl FnOnce(&InLane<MaintenanceIo>, &BlobStore) -> R + Send + 'static) -> R {
        let blobs = self.blobs.clone();
        tokens().maintenance_io.submit(&CancellationToken::new(), move |lane| job(lane, &blobs)).expect("lane").await.expect("job ran")
    }

    async fn name(&self, digest: &Digest, name: &str) -> PathBuf {
        let (copy, digest) = (self.copy(digest, name), digest.clone());
        let target = copy.clone();
        self.on(move |lane, blobs| blobs.name_copy(lane, &digest, &target).unwrap()).await;
        copy
    }

    async fn round(&self) -> Shared {
        let mut references: Vec<String> =
            std::fs::read_dir(self.blobs.copies_dir()).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
        self.on(move |lane, blobs| blobs.share_copies(lane, &mut references, Instant::now() + DAY)).await
    }

    fn holds(&self, digest: &Digest, bytes: &[u8]) -> bool {
        std::fs::read(self.blobs.path(digest)).unwrap() == bytes
    }
}

fn picture(tag: &str) -> Vec<u8> {
    [b"\x89PNG\r\n\x1a\n".as_slice(), tag.repeat(3000).as_bytes()].concat()
}

/// Writes `bytes` over the file at `path` as a program does that takes a read-only flag for no hindrance.
fn write_into(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write as _;
    let mut may = std::fs::metadata(path)?.permissions();
    #[allow(clippy::permissions_set_readonly_false, reason = "what such a program does")]
    may.set_readonly(false);
    std::fs::set_permissions(path, may)?;
    std::fs::OpenOptions::new().write(true).open(path)?.write_all(bytes)
}

/// Whatever is done to the path of a copy, the attachment stays what it was; a copy that went is made again.
#[tokio::test(flavor = "current_thread")]
async fn what_is_done_to_a_copy_never_reaches_the_attachment() {
    let rig = Rig::new();
    for access in [Access::Inherit, Access::OwnerOnly] {
        let bytes = picture(&format!("{access:?}"));
        let digest = rig.put(&bytes, access);
        let copy = rig.name(&digest, "a.png").await;
        assert_eq!(std::fs::read(&copy).unwrap(), bytes);
        #[cfg(windows)]
        {
            assert!(is_shared(&rig.blobs.path(&digest), &copy));
            assert_eq!(write_into(&copy, b"scribble").unwrap_err().kind(), io::ErrorKind::PermissionDenied);
            assert!(std::fs::OpenOptions::new().append(true).open(&copy).is_err());
            assert!(std::fs::File::create(&copy).is_err());
            assert!(crate::fsio::publish_file_with(&rig.blobs.path(&digest), &bytes, access).is_ok(), "a core repairs its blob by a rename");
        }
        #[cfg(not(windows))]
        write_into(&copy, b"scribble").unwrap();
        assert!(rig.holds(&digest, &bytes));
        let beside = copy.with_file_name("new.png");
        std::fs::write(&beside, b"cropped").unwrap();
        std::fs::rename(&beside, &copy).unwrap();
        rig.name(&digest, "a.png").await;
        assert_eq!(std::fs::read(&copy).unwrap(), b"cropped", "a file that is there is not replaced");
        assert_eq!(std::fs::read_dir(copy.parent().unwrap()).unwrap().count(), 1);
        assert!(rig.holds(&digest, &bytes));
        std::fs::remove_file(&copy).unwrap();
        assert!(rig.holds(&digest, &bytes));
        let path = copy.to_string_lossy().into_owned();
        assert_eq!(rig.on(move |lane, blobs| blobs.kept_copy(lane, &path)).await.as_deref(), copy.to_str());
        assert_eq!(std::fs::read(&copy).unwrap(), bytes);
    }
}

/// A document is worked in where it is: its copy can be written to, and is not made again over that.
#[tokio::test(flavor = "current_thread")]
async fn a_document_has_a_file_of_its_own() {
    let rig = Rig::new();
    let digest = rig.put(b"notes", Access::Inherit);
    let copy = rig.name(&digest, "notes.md").await;
    write_into(&copy, b"mine!").unwrap();
    rig.name(&digest, "notes.md").await;
    assert_eq!(std::fs::read(&copy).unwrap(), b"mine!");
    assert!(rig.holds(&digest, b"notes"));
}

/// The copies of before share their bytes after a round; a second one finds nothing to do, until a restore that kept their times
/// made them files of their own again.
#[tokio::test(flavor = "current_thread")]
async fn the_copies_of_before_come_to_share_their_bytes() {
    let rig = Rig::new();
    let bytes = picture("old");
    let digest = rig.put(&bytes, Access::Inherit);
    let copies = [rig.older(&digest, "a.png", &bytes, DAY), rig.older(&digest, "b.png", &bytes, DAY)];
    let cut_short = rig.older(&digest, ".a.png.tmp-0123456789abcdef", b"half", DAY);
    let shared = rig.round().await;
    assert!(copies.iter().all(|copy| std::fs::read(copy).unwrap() == bytes));
    assert!(!cut_short.exists());
    if shared.unsupported {
        return;
    }
    assert_eq!(shared, Shared { copies: 2, bytes: 2 * bytes.len() as u64, ..Shared::default() });
    assert!(copies.iter().all(|copy| is_shared(&rig.blobs.path(&digest), copy)));
    assert_eq!(rig.round().await, Shared::default());
    std::fs::remove_file(&copies[0]).unwrap();
    rig.older(&digest, "a.png", &bytes, DAY);
    assert_eq!(rig.round().await.copies, 1);
    assert!(rig.holds(&digest, &bytes));
}

/// What was changed, is no picture, may still be written to, or is all that is left of its attachment keeps its own bytes.
#[tokio::test(flavor = "current_thread")]
async fn a_copy_that_is_not_the_attachment_stays_as_it_is() {
    let rig = Rig::new();
    let (bytes, edited, notes) = (picture("one"), picture("two"), b"notes".as_slice());
    let (digest, text) = (rig.put(&bytes, Access::Inherit), rig.put(notes, Access::Inherit));
    let damaged = rig.put(&picture("three"), Access::Inherit);
    std::fs::write(rig.blobs.path(&damaged), b"torn").unwrap();
    let kept = [
        (rig.older(&digest, "edited.png", &edited, DAY), edited),
        (rig.older(&text, "notes.md", notes, DAY), notes.to_vec()),
        (rig.older(&damaged, "last.png", &picture("three"), DAY), picture("three")),
        (rig.older(&digest, "new.png", &bytes, Duration::ZERO), bytes),
    ];
    let shared = rig.round().await;
    assert_eq!((shared.copies, shared.bytes), (0, 0));
    for (copy, held) in &kept {
        assert_eq!(std::fs::read(copy).unwrap(), *held);
        assert!(!is_shared(&rig.blobs.path(&digest), copy), "{copy:?}");
    }
}
