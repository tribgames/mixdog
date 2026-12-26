//! The one blob store (FORMAT.md §4, SM §9): `<D>/blobs/sha256/<ab>/<64 hex>`, named by the SHA-256 of the bytes. The
//! core's own directory: no 1.4.5 code names it, and the migration gives it every 1.4.5 blob once
//! (`mixdog_migrate::legacy_blobs`).
//!
//! Unreferenced store-internal JSON slot blobs are reclaimed only by [`crate::blob_gc::collect_blobs`] during the idle
//! sweep (FORMAT.md §4.3); non-JSON blobs (images, attachments) and untyped JSON blobs are never deleted in Phase 1, and
//! log rewrites delete no blob directly. Every `put_unlaned` serialises with collection per digest through `blob_gc`.
#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "blob file I/O runs only in lane jobs (lane proof arguments)")]

use std::io::Read;
use std::path::Path;
use std::path::PathBuf;

use mixdog_protocol::BlobDescriptor;
use mixdog_protocol::MAX_BLOB_BYTES;
use mixdog_protocol::message_class::user_text::Blobs;
use mixdog_protocol::message_class::user_text::ReadError;
use mixdog_rt::InLane;
use sha2::Digest as _;
use sha2::Sha256;

use crate::fsio::Access;
use crate::fsio::IoError;
use crate::fsio::IoLane;
use crate::fsio::IoOp;
use crate::fsio::err;
use crate::schema::blob::BLOB_DIR;
use crate::schema::blob::BODY_MEDIA_TYPE;
use crate::schema::blob::BodyBlob;
use crate::schema::blob::DIGEST_PREFIX;
use crate::schema::bounded::Digest;

#[derive(Debug, thiserror::Error)]
pub enum BlobError {
    #[error("item too large: {bytes} bytes")]
    ItemTooLarge { bytes: u64 },
    #[error("blob missing: {digest}")]
    Missing { digest: Digest },
    #[error("blob corrupt: {digest}")]
    Corrupt { digest: Digest },
    #[error(transparent)]
    Io(#[from] IoError),
}

/// `sha256:<hex>` of `bytes`.
pub fn digest_of(bytes: &[u8]) -> Digest {
    Digest::try_from(digest_text(Sha256::digest(bytes))).expect("sha256 hex is a digest")
}

fn digest_text(hash: impl IntoIterator<Item = u8>) -> String {
    let mut text = String::with_capacity(DIGEST_PREFIX.len() + 64);
    text.push_str(DIGEST_PREFIX);
    for b in hash {
        text.push_str(&format!("{b:02x}"));
    }
    text
}

const ATTACHMENTS_DIR: &str = "prompt-attachments";
const COPIES_DIR: &str = "files";

/// The blob store's directory under data dir `data_dir`. One component at a time: the paths a failed read names carry
/// the platform's separator, as Node's `path.join` writes them.
pub(crate) fn blob_root(data_dir: &Path) -> PathBuf {
    BLOB_DIR.split('/').fold(data_dir.to_path_buf(), |path, part| path.join(part))
}

/// The 64 hex digits of `digest`: the reference the attachment layer names the blob by (`attachmentRef`).
pub fn hex(digest: &Digest) -> &str {
    &digest.as_str()[DIGEST_PREFIX.len()..]
}

/// The digest an attachment reference names (`/^[a-f0-9]{64}$/`, `attachmentPath`); `None` for anything else.
pub fn digest_of_reference(reference: &str) -> Option<Digest> {
    Digest::try_from(format!("{DIGEST_PREFIX}{reference}")).ok()
}

/// The copies made of one attachment, under the names it was attached by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Copies {
    pub reference: String,
    /// Name, size and last change of each.
    pub files: Vec<(String, u64, std::time::SystemTime)>,
    pub folder: PathBuf,
    /// The attachment itself is gone, or one of them is not of its size: something here is nowhere else.
    pub only: bool,
}

/// What came of [`BlobStore::remove_copies`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopiesRemoved {
    Gone,
    /// Something else is there now.
    Changed,
    /// One of them is not what was attached, or that is gone: they stay.
    Only,
}

/// Handle to the blob store; cheap to clone.
#[derive(Clone)]
pub struct BlobStore {
    root: PathBuf,
}

impl BlobStore {
    /// The store under data dir `data_dir`.
    pub fn new(data_dir: &Path) -> Self {
        Self { root: blob_root(data_dir) }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn path(&self, digest: &Digest) -> PathBuf {
        let h = hex(digest);
        self.root.join(&h[..2]).join(h)
    }

    /// Where copies of attachments under their own names live: `<D>/prompt-attachments/files/<reference>/<name>`.
    pub fn copies_dir(&self) -> PathBuf {
        let data_dir = self.root.ancestors().nth(BLOB_DIR.split('/').count()).unwrap_or(&self.root);
        data_dir.join(ATTACHMENTS_DIR).join(COPIES_DIR)
    }

    /// Every folder of [`Self::copies_dir`]: the copies made of one attachment.
    pub fn copies(&self, proof: &impl mixdog_fsio::ReadProof) -> std::io::Result<Vec<Copies>> {
        match mixdog_statefile::list_dir(proof, &self.copies_dir()) {
            Ok(names) => Ok(names.iter().filter_map(|name| self.copies_of(proof, name)).collect()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(error) => Err(error),
        }
    }

    /// The copies of attachment `reference`; `None` where there are none, or its folder is reached through a link.
    pub fn copies_of(&self, proof: &impl mixdog_fsio::ReadProof, reference: &str) -> Option<Copies> {
        let digest = digest_of_reference(reference)?;
        let (all, folder) = (self.copies_dir(), self.copies_dir().join(reference));
        if mixdog_statefile::link_below(proof, all.parent()?.parent()?, &folder).is_some() {
            return None;
        }
        let mut names = mixdog_statefile::list_dir(proof, &folder).ok()?;
        names.sort();
        let files = names.into_iter().map(|name| {
            let meta = mixdog_fsio::symlink_metadata(proof, folder.join(&name)).ok();
            let changed = meta.as_ref().and_then(|meta| meta.modified().ok()).unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            (name, meta.map_or(0, |meta| meta.len()), changed)
        });
        let files: Vec<_> = files.collect();
        let attached = mixdog_fsio::symlink_metadata(proof, self.path(&digest)).ok().map(|meta| meta.len());
        let only = attached.is_none_or(|attached| files.iter().any(|(_, bytes, _)| *bytes != attached));
        Some(Copies { reference: reference.to_owned(), files, folder, only })
    }

    /// Removes `copies` as long as they are what was found: the attachment itself stays, and a copy is made again when its
    /// path is read ([`Self::kept_copy`]). One somebody worked in stays, and one whose attachment is not there whole.
    pub fn remove_copies(&self, proof: &impl mixdog_fsio::WriteProof, copies: &Copies) -> std::io::Result<CopiesRemoved> {
        match self.copies_of(proof, &copies.reference) {
            Some(found) if found == *copies => {}
            Some(_) => return Ok(CopiesRemoved::Changed),
            None => return Ok(CopiesRemoved::Gone),
        }
        let Some(digest) = digest_of_reference(&copies.reference) else { return Ok(CopiesRemoved::Only) };
        let attached = |path: PathBuf| mixdog_fsio::read(proof, path).is_ok_and(|bytes| digest_of(&bytes) == digest);
        if copies.only || !attached(self.path(&digest)) || !copies.files.iter().all(|(name, ..)| attached(copies.folder.join(name))) {
            return Ok(CopiesRemoved::Only);
        }
        let data = self.root.ancestors().nth(BLOB_DIR.split('/').count()).unwrap_or(&self.root);
        let last = mixdog_statefile::Last { unused: true, unchanged: true, allowed: true };
        let copy = copies.folder.join("copy");
        mixdog_statefile::last_check(proof, &mixdog_statefile::kind_root(data, &copy), &copy, last).map_err(std::io::Error::other)?;
        for (name, ..) in &copies.files {
            mixdog_fsio::remove_file(proof, copies.folder.join(name))?;
        }
        mixdog_fsio::remove_dir(proof, &copies.folder)?;
        Ok(CopiesRemoved::Gone)
    }

    /// The file `path` names when it is a copy under [`Self::copies_dir`], made again from its blob when it is gone; `None`
    /// when the blob is gone too. A copy that is there keeps what was done to it, and any other path is answered as it is.
    pub fn kept_copy<L: IoLane>(&self, lane: &InLane<L>, path: &str) -> Option<String> {
        let own = || Some(path.to_owned());
        let parts: Vec<&str> = path.rsplitn(5, ['/', '\\']).collect();
        let [name, reference, COPIES_DIR, ATTACHMENTS_DIR, _] = parts[..] else { return own() };
        let Some(digest) = digest_of_reference(reference) else { return own() };
        let target = self.copies_dir().join(reference).join(name);
        if Path::new(path).is_file() {
            return own();
        }
        if !target.is_file() {
            match self.read(lane, &digest) {
                // A copy that cannot be written leaves the path as it is: reading it says what is wrong.
                Ok(bytes) if crate::fsio::publish_file_with(&target, &bytes, Access::Inherit).is_err() => return own(),
                Ok(_) => {}
                Err(BlobError::Missing { .. } | BlobError::Corrupt { .. }) => return None,
                Err(_) => return own(),
            }
        }
        Some(target.to_string_lossy().into_owned())
    }

    /// [`Self::kept_copy`] for the store's own files alone, its blobs and their copies; `None` for any other path.
    pub fn own_file<L: IoLane>(&self, lane: &InLane<L>, path: &str) -> Option<String> {
        let kept = self.kept_copy(lane, path)?;
        let copies = self.copies_dir();
        let within = [copies.as_path(), &self.root].into_iter().find_map(|dir| Path::new(&kept).strip_prefix(dir).ok())?;
        within.components().all(|part| matches!(part, std::path::Component::Normal(_))).then_some(kept)
    }

    /// [`Self::put_unlaned`] creating the file with `access` ([`crate::fsio::publish_file_with`], which needs no write
    /// lane): the session's prompt-attachment intake and staged originals publish from the lane they run on.
    pub fn put_with<L: IoLane>(&self, _lane: &InLane<L>, bytes: &[u8], access: Access) -> Result<Digest, BlobError> {
        self.put_unlaned(bytes, |path, bytes| crate::fsio::publish_file_with(path, bytes, access))
    }

    /// [`Self::put_unlaned`] on a write lane.
    pub fn put<L: crate::fsio::WriteLane>(&self, lane: &InLane<L>, bytes: &[u8]) -> Result<Digest, BlobError> {
        self.put_unlaned(bytes, |path, bytes| crate::fsio::publish_file(lane, path, bytes))
    }

    /// Publishes `bytes` (SM §7.5 step 1) for a frame about to be committed and returns their digest. An existing file whose
    /// bytes hash to its name is kept; any other (unreadable, or cut short by a crash) is replaced by the publish's rename:
    /// these bytes are the ones the name stands for (`saveBuffer`, `attachments/store.mjs:146-160`).
    pub(crate) fn put_unlaned(&self, bytes: &[u8], publish: impl FnOnce(&Path, &[u8]) -> Result<(), IoError>) -> Result<Digest, BlobError> {
        if bytes.len() as u64 > MAX_BLOB_BYTES {
            return Err(BlobError::ItemTooLarge { bytes: bytes.len() as u64 });
        }
        let digest = digest_of(bytes);
        let path = self.path(&digest);
        // Serialise put (including dedupe hits) with blob GC on the same digest and mark it active for any
        // in-progress collection epoch.
        let _put_lock = crate::blob_gc::lock_for_put(&digest);
        if read_verified(&path, &digest).is_err() {
            publish(&path, bytes)?;
        }
        Ok(digest)
    }

    /// The bytes of `digest`, verified (`blobCorrupt` on a mismatch).
    pub fn read<L: IoLane>(&self, _lane: &InLane<L>, digest: &Digest) -> Result<Vec<u8>, BlobError> {
        read_verified(&self.path(digest), digest)
    }

    /// The size of the stored file of `digest` (`statSync(attachmentPath(ref)).size`, no
    /// verification); `None` when it is not there.
    pub fn len<L: IoLane>(&self, _lane: &InLane<L>, digest: &Digest) -> Result<Option<u64>, BlobError> {
        let path = self.path(digest);
        match std::fs::metadata(&path) {
            Ok(meta) => Ok(Some(meta.len())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(err(IoOp::Open, &path)(e).into()),
        }
    }

    /// Streams the file of `digest` through SHA-256 without holding its bytes: its length when they hash to its name
    /// (`blobCorrupt` otherwise). A reader that pages a blob verifies it once with this, then reads pages with
    /// [`Self::read_range`].
    pub fn verify<L: IoLane>(&self, _lane: &InLane<L>, digest: &Digest) -> Result<u64, BlobError> {
        let path = self.path(digest);
        let file = open_blob(&path, digest)?;
        let mut hasher = Sha256::new();
        let len = std::io::copy(&mut file.take(MAX_BLOB_BYTES + 1), &mut HashWriter(&mut hasher)).map_err(err(IoOp::Read, &path))?;
        if digest_text(hasher.finalize()) != digest.as_str() {
            return Err(BlobError::Corrupt { digest: digest.clone() });
        }
        Ok(len)
    }

    /// Up to `len` bytes of the file of `digest` from `offset` (fewer at its end), not verified: for a blob
    /// [`Self::verify`] accepted.
    pub fn read_range<L: IoLane>(&self, _lane: &InLane<L>, digest: &Digest, offset: u64, len: usize) -> Result<Vec<u8>, BlobError> {
        use std::io::Seek as _;
        let path = self.path(digest);
        let mut file = open_blob(&path, digest)?;
        file.seek(std::io::SeekFrom::Start(offset)).map_err(err(IoOp::Read, &path))?;
        let mut bytes = Vec::with_capacity(len.min(1 << 20));
        file.take(len as u64).read_to_end(&mut bytes).map_err(err(IoOp::Read, &path))?;
        Ok(bytes)
    }

    pub(crate) fn read_unlaned(&self, digest: &Digest) -> Result<Vec<u8>, BlobError> {
        read_verified(&self.path(digest), digest)
    }
}

/// Feeds what is written to a hasher.
struct HashWriter<'a>(&'a mut Sha256);

impl std::io::Write for HashWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.update(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn open_blob(path: &Path, digest: &Digest) -> Result<std::fs::File, BlobError> {
    match std::fs::File::open(path) {
        Ok(f) => Ok(f),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(BlobError::Missing { digest: digest.clone() }),
        Err(e) => Err(err(IoOp::Open, path)(e).into()),
    }
}

fn read_verified(path: &Path, digest: &Digest) -> Result<Vec<u8>, BlobError> {
    let mut file = open_blob(path, digest)?;
    let mut bytes = Vec::new();
    file.by_ref().take(MAX_BLOB_BYTES + 1).read_to_end(&mut bytes).map_err(err(IoOp::Read, path))?;
    if digest_of(&bytes) != *digest {
        return Err(BlobError::Corrupt { digest: digest.clone() });
    }
    Ok(bytes)
}

/// The store inside one lane job, as the stored text is read through it (the session's user text, the compaction, the
/// transcript commit).
pub struct LaneBlobs<'a, L> {
    pub blobs: &'a BlobStore,
    pub lane: &'a InLane<L>,
}

impl<L: IoLane> Blobs for LaneBlobs<'_, L> {
    /// `readAttachmentTextWithin` (store.mjs:430): the blob's UTF-8 text when the file holds at most `max_bytes`, `None` when
    /// it holds more. A file that is not there is `Missing`; a reference off the pattern (`attachmentPath` throws), an empty or
    /// non-regular file, one whose bytes do not hash to its name, and every other failure are `Other`. The size is the file's
    /// own, and at most `max_bytes + 1` bytes are read.
    fn text_within(&self, reference: &str, max_bytes: u64) -> Result<Option<String>, ReadError> {
        let digest = digest_of_reference(reference).ok_or(ReadError::Other)?;
        let path = self.blobs.path(&digest);
        let failure = |error: std::io::Error| if error.kind() == std::io::ErrorKind::NotFound { ReadError::Missing } else { ReadError::Other };
        let meta = mixdog_statefile::metadata(self.lane, &path).map_err(failure)?;
        if !meta.is_file() || meta.len() == 0 {
            return Err(ReadError::Other);
        }
        if meta.len() > max_bytes {
            return Ok(None);
        }
        let wanted = usize::try_from(max_bytes.saturating_add(1)).unwrap_or(usize::MAX);
        let bytes = mixdog_statefile::read_range(self.lane, &path, 0, wanted).map_err(failure)?;
        if bytes.len() as u64 > max_bytes {
            return Ok(None);
        }
        if digest_of(&bytes) != digest {
            return Err(ReadError::Other);
        }
        Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
    }
}

/// The descriptor of a body slot whose encoding is `bytes`.
pub fn body_blob(bytes: &[u8]) -> BodyBlob {
    BodyBlob::try_from(BlobDescriptor { digest: digest_of(bytes), bytes: bytes.len() as u64, media_type: BODY_MEDIA_TYPE.to_owned() })
        .expect("a body descriptor is well formed")
}
