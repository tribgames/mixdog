//! The versioned image verdict store. Every image enters through [`ImageVault::import`]: the bytes are digested once, validated
//! once behind the process-wide admission controller, the original and its PNG rendition are published as blobs through the
//! blob store's `put_with` (no ownership ticket; Phase 1 blob reclamation only deletes store-internal JSON slot blobs and
//! never deletes images, FORMAT.md §4.3), and the verdict is linked last as an
//! atomically written manifest under `<data>/image-vault/<original digest>.v<validator version>`. A manifest exists only after
//! its blobs do; a crash between leaves blobs without a verdict, which the next import finishes. The send path reads manifests
//! and blobs, never decodes.

use std::collections::HashMap;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::PoisonError;
use std::sync::Weak;
use std::time::Duration;
use std::time::Instant;
use std::time::SystemTime;

use mixdog_image_egress::Choice;
use mixdog_image_egress::ImageFacts;
use mixdog_image_egress::ImageKind;
use mixdog_image_egress::Manifest;
use mixdog_image_egress::Outcome;
use mixdog_image_egress::Rendition;
use mixdog_image_egress::admission::AdmitError;
use mixdog_image_egress::admission::Cancel;
use mixdog_image_egress::admission::Coalescer;
use mixdog_image_egress::admission::WORKER_BYTES;
use mixdog_image_egress::admission::global;
use mixdog_imaging::os_heic::HeicCodec as HeicCodecDyn;
use mixdog_imaging::validate::Reject;
use mixdog_imaging::validate::VALIDATOR_VERSION;
use mixdog_imaging::validate::Validated;
use mixdog_imaging::validate::validate_held;
use mixdog_imaging::validate::validate_with;
use mixdog_imaging::validate::with_base64;
use mixdog_rt::InLane;
use mixdog_statefile::Access;
use mixdog_statefile::IoLane;

use mixdog_store::blobs::BlobStore;
use mixdog_store::blobs::digest_of;
use mixdog_store::blobs::digest_of_reference;
use mixdog_store::blobs::hex;

use mixdog_store::fsio::publish_file_with;

const DIR: &str = "image-vault";
const IMAGE_BYTE_CACHE_MAX_ENTRIES: usize = 64;
const IMAGE_BYTE_CACHE_MAX_BYTES: usize = 64 * 1024 * 1024;
/// The start of a JPEG file read for its orientation: room for its metadata segments of 64 KiB before the picture.
const JPEG_HEAD_BYTES: u64 = 256 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum CachedVariant {
    Original,
    Rendition,
}

impl From<Choice> for CachedVariant {
    fn from(choice: Choice) -> Self {
        match choice {
            Choice::Original => Self::Original,
            Choice::Rendition => Self::Rendition,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
struct ByteCacheKey {
    /// Canonical 64-hex blob reference string (`blobs::hex(&digest)`), matching `Manifest.original` / `Rendition.digest`.
    reference: String,
    variant: CachedVariant,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct BlobStamp {
    len: u64,
    modified: SystemTime,
    #[cfg(unix)]
    ino: u64,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ctime: i64,
    #[cfg(unix)]
    ctime_nsec: i64,
    #[cfg(windows)]
    created: u64,
    #[cfg(windows)]
    file_attributes: u32,
}

impl BlobStamp {
    fn from_metadata(meta: &std::fs::Metadata) -> Option<Self> {
        let modified = meta.modified().ok()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt as _;
            Some(Self { len: meta.len(), modified, ino: meta.ino(), dev: meta.dev(), ctime: meta.ctime(), ctime_nsec: meta.ctime_nsec() })
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt as _;
            Some(Self { len: meta.len(), modified, created: meta.creation_time(), file_attributes: meta.file_attributes() })
        }
        #[cfg(not(any(unix, windows)))]
        {
            Some(Self { len: meta.len(), modified })
        }
    }
}

struct CachedBlob {
    stamp: BlobStamp,
    bytes: Arc<[u8]>,
    used: Instant,
}

struct ByteCache {
    entries: HashMap<ByteCacheKey, CachedBlob>,
    total_bytes: usize,
    max_entries: usize,
    max_bytes: usize,
}

impl ByteCache {
    fn new(max_entries: usize, max_bytes: usize) -> Self {
        Self { entries: HashMap::new(), total_bytes: 0, max_entries, max_bytes }
    }

    fn get_if_matching(&mut self, key: &ByteCacheKey, stamp: Option<BlobStamp>) -> Option<Arc<[u8]>> {
        let Some(stamp) = stamp else {
            self.remove(key);
            return None;
        };
        if let Some(entry) = self.entries.get_mut(key).filter(|entry| entry.stamp == stamp) {
            entry.used = Instant::now();
            return Some(Arc::clone(&entry.bytes));
        }
        self.remove(key);
        None
    }

    fn insert(&mut self, key: ByteCacheKey, stamp: BlobStamp, bytes: Arc<[u8]>) {
        let incoming = bytes.len();
        self.remove(&key);
        if self.max_entries == 0 || incoming > self.max_bytes {
            return;
        }
        while !self.entries.is_empty() && (self.entries.len() >= self.max_entries || self.total_bytes.saturating_add(incoming) > self.max_bytes) {
            let Some(oldest) = self.entries.iter().min_by_key(|(_, entry)| entry.used).map(|(k, _)| k.clone()) else {
                break;
            };
            self.remove(&oldest);
        }
        self.total_bytes = self.total_bytes.saturating_add(incoming);
        self.entries.insert(key, CachedBlob { stamp, bytes, used: Instant::now() });
    }

    fn remove(&mut self, key: &ByteCacheKey) {
        if let Some(old) = self.entries.remove(key) {
            self.total_bytes = self.total_bytes.saturating_sub(old.bytes.len());
        }
    }

    fn remove_reference(&mut self, reference: &str) {
        self.remove(&ByteCacheKey { reference: reference.to_owned(), variant: CachedVariant::Original });
        self.remove(&ByteCacheKey { reference: reference.to_owned(), variant: CachedVariant::Rendition });
    }
}

/// The byte caches that were given bytes, of whichever vault: one is made wherever a store is at hand.
static FILLED: Mutex<Vec<Weak<Mutex<ByteCache>>>> = Mutex::new(Vec::new());

fn note_filled(cache: &Arc<Mutex<ByteCache>>) {
    let mut filled = FILLED.lock().unwrap_or_else(PoisonError::into_inner);
    if !filled.iter().any(|held| std::ptr::eq(held.as_ptr(), Arc::as_ptr(cache))) {
        filled.push(Arc::downgrade(cache));
    }
}

/// Lets go of the image bytes every vault of the process keeps and nothing read for `idle`; the next read takes them from disk.
pub fn drop_unused_bytes(idle: Duration) {
    FILLED.lock().unwrap_or_else(PoisonError::into_inner).retain(|held| {
        let Some(cache) = held.upgrade() else { return false };
        let mut cache = cache.lock().unwrap_or_else(PoisonError::into_inner);
        cache.entries.retain(|_, entry| entry.used.elapsed() < idle);
        cache.total_bytes = cache.entries.values().map(|entry| entry.bytes.len()).sum();
        true
    });
}

/// Why an import produced no verdict. A transient failure is never stored.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ImportError {
    /// The queue was full or the caller cancelled; try again.
    Transient(AdmitError),
    /// A blob or the manifest could not be written; the text names it. Nothing is claimed as stored.
    Storage(String),
    /// The stored file a reference names is not there; there is nothing to import, and the person has to replace the image.
    Missing(String),
    /// The text is not base64 of an image-sized payload; there are no bytes to key a verdict by, so none is stored.
    Invalid(String),
}

/// What a manifest lookup found.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Lookup {
    Found(Manifest),
    Absent,
    /// A manifest of another validator version: migration re-runs it, it is not used.
    Stale {
        version: u32,
    },
    /// The manifest file exists and is not intact.
    Damaged,
}

/// Failure to read the stored bytes of an accepted image on the send path.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ReadError {
    Missing,
    Corrupt,
}

#[derive(Clone)]
pub struct ImageVault {
    blobs: BlobStore,
    dir: PathBuf,
    codec: Arc<dyn HeicCodecDyn>,
    byte_cache: Arc<Mutex<ByteCache>>,
}

/// Stored with the verdict and shown as it is. The Store names are the ones Microsoft documents for opening HEIC on Windows.
#[cfg(windows)]
const HEIC_NO_DECODER: &str = "this is a HEIC image and this PC cannot read it; convert it to JPEG or PNG and attach it again, or install \"HEIF Image Extensions\" and \"HEVC Video Extensions\" from the Microsoft Store";
#[cfg(not(windows))]
const HEIC_NO_DECODER: &str = "this is a HEIC image and this PC cannot read it; convert it to JPEG or PNG and attach it again";
const HEIC_UNDECODABLE: &str = "this is a HEIC image and this PC cannot read it; convert it to JPEG or PNG and attach it again";

pub fn refusal_text(reject: Reject) -> &'static str {
    match reject {
        Reject::NotAnImage => "it is not an image this app can read",
        Reject::Corrupt => "its data is damaged or incomplete",
        Reject::TooLarge => "it is too large to process",
        Reject::HeicNoDecoder => HEIC_NO_DECODER,
        Reject::HeicUndecodable => HEIC_UNDECODABLE,
        Reject::Busy | Reject::Cancelled => "interrupted",
    }
}

/// Width and height of a rendition just made by the encoder (at most the provider box).
fn rendition_size(bytes: &[u8]) -> (u32, u32) {
    mixdog_imaging::decoded_dimensions(bytes).unwrap_or((0, 0))
}

fn storage<E: std::fmt::Debug>(what: &str, error: E) -> ImportError {
    ImportError::Storage(format!("{what}: {error:?}"))
}

/// The operating system's HEIC codec.
struct SystemCodec;

impl HeicCodecDyn for SystemCodec {
    fn decode(&self, bytes: &[u8], max_pixels: u64) -> Result<mixdog_imaging::decode::Raster, mixdog_imaging::os_heic::HeicFailure> {
        mixdog_imaging::os_heic::system().decode(bytes, max_pixels)
    }
}

type Flight = Result<Manifest, ImportError>;

fn flights() -> &'static Coalescer<(String, u32), Flight> {
    static FLIGHTS: OnceLock<Coalescer<(String, u32), Flight>> = OnceLock::new();
    FLIGHTS.get_or_init(Coalescer::default)
}

impl ImageVault {
    /// The vault of the data dir a blob store lives under (`<data>/blobs/sha256`).
    pub fn for_blobs(blobs: BlobStore) -> Self {
        let data = blobs.root().parent().and_then(Path::parent).expect("the blob dir is under <data>/blobs").to_path_buf();
        Self::new(blobs, &data)
    }

    pub fn new(blobs: BlobStore, data_dir: &Path) -> Self {
        Self {
            blobs,
            dir: data_dir.join(DIR),
            codec: Arc::new(SystemCodec),
            byte_cache: Arc::new(Mutex::new(ByteCache::new(IMAGE_BYTE_CACHE_MAX_ENTRIES, IMAGE_BYTE_CACHE_MAX_BYTES))),
        }
    }

    /// The vault with another HEIC codec (a test stands one in).
    pub fn with_codec(mut self, codec: Arc<dyn HeicCodecDyn>) -> Self {
        self.codec = codec;
        self
    }

    #[cfg(test)]
    fn with_cache_limits(mut self, max_entries: usize, max_bytes: usize) -> Self {
        self.byte_cache = Arc::new(Mutex::new(ByteCache::new(max_entries, max_bytes)));
        self
    }

    #[cfg(test)]
    fn cache_stats(&self) -> (usize, usize) {
        let cache = self.byte_cache();
        (cache.entries.len(), cache.total_bytes)
    }

    fn byte_cache(&self) -> std::sync::MutexGuard<'_, ByteCache> {
        self.byte_cache.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn manifest_path(&self, original: &str, version: u32) -> PathBuf {
        self.dir.join(format!("{original}.v{version}"))
    }

    /// The manifest of `original` (64 hex) at the current validator version.
    pub fn lookup<L: IoLane>(&self, lane: &InLane<L>, original: &str) -> Lookup {
        let current = self.manifest_path(original, VALIDATOR_VERSION);
        match mixdog_fsio::read_to_string(lane, &current) {
            Ok(text) => match Manifest::decode(&text) {
                Some(manifest) if manifest.original == original && manifest.validator_version == VALIDATOR_VERSION => Lookup::Found(manifest),
                _ => Lookup::Damaged,
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => self.older(lane, original),
            Err(_) => Lookup::Damaged,
        }
    }

    fn older<L: IoLane>(&self, lane: &InLane<L>, original: &str) -> Lookup {
        for version in (1..VALIDATOR_VERSION).rev() {
            if mixdog_statefile::metadata(lane, &self.manifest_path(original, version)).is_ok() {
                return self.carried_over(lane, original, version).map_or(Lookup::Stale { version }, Lookup::Found);
            }
        }
        Lookup::Absent
    }

    /// The verdict of `version` recorded as the current one, when the current validator could not answer otherwise. Version 5 turned
    /// renditions upright, so a verdict of version 4 stands unless it has a rendition of a picture whose EXIF turns it.
    fn carried_over<L: IoLane>(&self, lane: &InLane<L>, original: &str, version: u32) -> Option<Manifest> {
        if (version, VALIDATOR_VERSION) != (4, 5) {
            return None;
        }
        let text = mixdog_fsio::read_to_string(lane, self.manifest_path(original, version)).ok()?;
        let mut manifest = Manifest::decode(&text).filter(|manifest| manifest.original == original && manifest.validator_version == version)?;
        if let Outcome::Accepted { kind, rendition: Some(_), .. } = &manifest.outcome
            && matches!(kind, ImageKind::Jpeg | ImageKind::Png | ImageKind::Webp | ImageKind::Tiff)
        {
            // A JPEG's headers are at its start; the other formats may keep the orientation anywhere.
            let head = if *kind == ImageKind::Jpeg { manifest.encoded_len.min(JPEG_HEAD_BYTES) } else { manifest.encoded_len };
            let bytes = self.blobs.read_range(lane, &digest_of_reference(original)?, 0, usize::try_from(head).ok()?).ok()?;
            if mixdog_imaging::decode::stored_orientation(&bytes) != Some(1) {
                return None;
            }
        }
        manifest.validator_version = VALIDATOR_VERSION;
        // Not written, it is only carried over again next time.
        let _ = publish_file_with(&self.manifest_path(original, VALIDATOR_VERSION), manifest.encode().as_bytes(), Access::Inherit);
        Some(manifest)
    }

    /// Both blobs a manifest names are present (length only: the send path verifies content when it reads them).
    fn blobs_present<L: IoLane>(&self, lane: &InLane<L>, manifest: &Manifest) -> bool {
        let present = |reference: &str, len: u64| {
            digest_of_reference(reference).is_some_and(|digest| matches!(self.blobs.len(lane, &digest), Ok(Some(found)) if found == len))
        };
        match &manifest.outcome {
            Outcome::Refused { .. } => true,
            Outcome::Accepted { rendition, .. } => {
                present(&manifest.original, manifest.encoded_len) && rendition.as_ref().is_none_or(|r| present(&r.digest, r.encoded_len))
            }
        }
    }

    /// The current manifest of `original` when it is intact and its blobs are present.
    fn intact<L: IoLane>(&self, lane: &InLane<L>, original: &str) -> Option<Manifest> {
        match self.lookup(lane, original) {
            Lookup::Found(manifest) if self.blobs_present(lane, &manifest) => Some(manifest),
            _ => None,
        }
    }

    /// Whether `reference` (64 hex) already holds a current manifest and its blobs on disk.
    pub fn has_verdict<L: IoLane>(&self, lane: &InLane<L>, reference: &str) -> bool {
        digest_of_reference(reference).is_some() && self.intact(lane, reference).is_some()
    }

    /// Import `bytes` as `name`. The existing verdict is returned without decoding when it is intact and its blobs are present;
    /// a missing blob is republished (repair). Equal concurrent imports share one validation.
    pub fn import<L: IoLane>(&self, lane: &InLane<L>, bytes: &[u8], name: &str, cancel: &Cancel) -> Result<Manifest, ImportError> {
        let original = hex(&digest_of(bytes)).to_owned();
        if let Some(manifest) = self.intact(lane, &original) {
            return Ok(manifest);
        }
        let key = (original.clone(), VALIDATOR_VERSION);
        let result = flights().run(key, cancel, |_stop| self.validate_and_store(lane, &original, bytes, name, cancel));
        match result {
            Ok(flight) => flight,
            Err(admit) => Err(ImportError::Transient(admit)),
        }
    }

    fn validate_and_store<L: IoLane>(&self, lane: &InLane<L>, original: &str, bytes: &[u8], name: &str, cancel: &Cancel) -> Flight {
        // A flight that finished while this caller queued has already stored the verdict.
        if let Some(manifest) = self.intact(lane, original) {
            return Ok(manifest);
        }
        self.finish(lane, original, bytes, name, validate_with(bytes, global(), cancel, self.codec.as_ref()))
    }

    /// Record the verdict `validated` for `bytes`: blobs first, the manifest last. A transient rejection stores nothing.
    fn finish<L: IoLane>(&self, lane: &InLane<L>, original: &str, bytes: &[u8], name: &str, validated: Result<Validated, Reject>) -> Flight {
        let encoded_len = bytes.len() as u64;
        let outcome = match validated {
            Ok(validated) => self.store_blobs(lane, bytes, validated)?,
            // The original is kept beside its refusal: a later validator, codec or replacement decision starts from the bytes.
            Err(reject) if reject.is_permanent() => {
                let published = self.blobs.put_with(lane, bytes, Access::Inherit).map_err(|e| storage("original blob", e))?;
                self.byte_cache().remove_reference(hex(&published));
                Outcome::Refused { text: refusal_text(reject).to_owned() }
            }
            Err(Reject::Cancelled) => return Err(ImportError::Transient(AdmitError::Cancelled)),
            Err(_) => return Err(ImportError::Transient(AdmitError::Busy)),
        };
        let manifest = Manifest { validator_version: VALIDATOR_VERSION, original: original.to_owned(), name: name.to_owned(), encoded_len, outcome };
        // `finish` runs on interactive lanes too, which have no write proof; the directory is created as the original did.
        #[allow(clippy::disallowed_methods, reason = "runs on a lane job, interactive or durability; the interactive lane has no write proof")]
        std::fs::create_dir_all(&self.dir).map_err(|e| storage("image-vault dir", e))?;
        publish_file_with(&self.manifest_path(original, VALIDATOR_VERSION), manifest.encode().as_bytes(), Access::Inherit)
            .map_err(|e| storage("manifest", e))?;
        Ok(manifest)
    }

    /// Import base64 (a legacy inline image, a pasted payload). The text is bounded and decoded strictly under the worker slot,
    /// keyed by the digest of the binary and never of the text; an intact verdict is reused without validation.
    pub fn import_base64<L: IoLane>(&self, lane: &InLane<L>, base64: &str, name: &str, cancel: &Cancel) -> Result<Manifest, ImportError> {
        let held = with_base64(base64, global(), cancel, |bytes, held| {
            let original = hex(&digest_of(&bytes)).to_owned();
            if let Some(manifest) = self.intact(lane, &original) {
                return Ok(Ok(manifest));
            }
            Ok(self.finish(lane, &original, &bytes, name, validate_held(&bytes, held, global(), cancel, self.codec.as_ref())))
        });
        match held {
            Ok(flight) => flight,
            Err(Reject::Busy) => Err(ImportError::Transient(AdmitError::Busy)),
            Err(Reject::Cancelled) => Err(ImportError::Transient(AdmitError::Cancelled)),
            Err(reject) => Err(ImportError::Invalid(refusal_text(reject).to_owned())),
        }
    }

    /// Import an image already stored as an attachment blob (a legacy `attachmentRef`). The blob is read, verified, under the
    /// worker slot; an unreadable or oversize one is a named failure, never a guess.
    pub fn import_blob_ref<L: IoLane>(&self, lane: &InLane<L>, reference: &str, name: &str, cancel: &Cancel) -> Result<Manifest, ImportError> {
        let digest = digest_of_reference(reference).ok_or_else(|| ImportError::Invalid("not an attachment reference".into()))?;
        if let Some(manifest) = self.intact(lane, reference) {
            return Ok(manifest);
        }
        let _permit = global().acquire(WORKER_BYTES, cancel).map_err(ImportError::Transient)?;
        match self.blobs.len(lane, &digest) {
            Ok(Some(len)) if len < WORKER_BYTES => {}
            Ok(Some(_)) => return Err(ImportError::Invalid(refusal_text(Reject::TooLarge).to_owned())),
            Ok(None) => return Err(ImportError::Missing(format!("attachment {reference} is missing"))),
            Err(error) => return Err(storage("attachment blob", error)),
        }
        let bytes = self.blobs.read(lane, &digest).map_err(|e| storage("attachment blob", e))?;
        self.finish(lane, reference, &bytes, name, validate_held(&bytes, 0, global(), cancel, self.codec.as_ref()))
    }

    /// Publish the original and the rendition; the manifest is written after both.
    fn store_blobs<L: IoLane>(&self, lane: &InLane<L>, bytes: &[u8], validated: Validated) -> Result<Outcome, ImportError> {
        let original = self.blobs.put_with(lane, bytes, Access::Inherit).map_err(|e| storage("original blob", e))?;
        self.byte_cache().remove_reference(hex(&original));
        let rendition = match validated.rendition {
            Some((kind, png)) => {
                let digest = self.blobs.put_with(lane, &png, Access::Inherit).map_err(|e| storage("rendition blob", e))?;
                let rendition_ref = hex(&digest).to_owned();
                self.byte_cache().remove_reference(&rendition_ref);
                let (width, height) = rendition_size(&png);
                Some(Rendition { kind, digest: rendition_ref, width, height, encoded_len: png.len() as u64 })
            }
            None => None,
        };
        Ok(Outcome::Accepted { kind: validated.kind, width: validated.width, height: validated.height, frames: validated.frames, rendition })
    }

    /// The bytes of the original or rendition `choice` selects: a verified blob read (cached in memory across repeated sends
    /// after validating the on-disk `(len, mtime)` metadata), no decoding, no hashing of base64.
    pub fn bytes_for<L: IoLane>(&self, lane: &InLane<L>, manifest: &Manifest, choice: Choice) -> Result<Arc<[u8]>, ReadError> {
        let reference = match (&manifest.outcome, choice) {
            (Outcome::Accepted { .. }, Choice::Original) => manifest.original.as_str(),
            (Outcome::Accepted { rendition: Some(r), .. }, Choice::Rendition) => r.digest.as_str(),
            _ => return Err(ReadError::Missing),
        };
        let digest = digest_of_reference(reference).ok_or(ReadError::Corrupt)?;
        let key = ByteCacheKey { reference: hex(&digest).to_owned(), variant: CachedVariant::from(choice) };
        let blob_path = self.blobs.path(&digest);
        let stamp = match mixdog_statefile::metadata(lane, &blob_path) {
            Ok(meta) => BlobStamp::from_metadata(&meta),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                self.byte_cache().remove(&key);
                return Err(ReadError::Missing);
            }
            Err(_) => {
                self.byte_cache().remove(&key);
                return Err(ReadError::Corrupt);
            }
        };
        if let Some(cached) = self.byte_cache().get_if_matching(&key, stamp) {
            return Ok(cached);
        }
        let bytes: Arc<[u8]> = match self.blobs.read(lane, &digest) {
            Ok(bytes) => Arc::from(bytes),
            Err(mixdog_store::blobs::BlobError::Missing { .. }) => {
                self.byte_cache().remove(&key);
                return Err(ReadError::Missing);
            }
            Err(_) => {
                self.byte_cache().remove(&key);
                return Err(ReadError::Corrupt);
            }
        };
        if let Some(after) = mixdog_statefile::metadata(lane, &blob_path).ok().and_then(|meta| BlobStamp::from_metadata(&meta))
            && stamp == Some(after)
            && bytes.len() as u64 == after.len
        {
            self.byte_cache().insert(key, after, Arc::clone(&bytes));
            note_filled(&self.byte_cache);
        }
        Ok(bytes)
    }

    /// The facts of an intact accepted manifest.
    pub fn facts(manifest: &Manifest) -> Option<ImageFacts> {
        manifest.facts()
    }
}

#[cfg(test)]
mod tests {
    use mixdog_core_base::support::on_lane_wait as on_lane;
    use mixdog_image_egress::admission::global;
    use mixdog_imaging::Format;
    use mixdog_imaging::decode::Raster;
    use mixdog_imaging::encode::encode_in_format;
    use tokio_util::sync::CancellationToken;

    use super::*;

    fn picture(format: Format, width: u32, height: u32) -> Vec<u8> {
        let data = (0..width * height).flat_map(|i| [(i % 251) as u8, (i % 13) as u8 * 19, (i % 7) as u8 * 36]).collect();
        encode_in_format(&Raster { width, height, has_alpha: false, data }, format).unwrap()
    }

    struct World {
        dir: tempfile::TempDir,
        tokens: mixdog_rt::LaneTokens,
    }

    impl World {
        fn new() -> Self {
            Self { dir: tempfile::tempdir().unwrap(), tokens: mixdog_rt::testing::tokens() }
        }

        fn vault(&self) -> ImageVault {
            ImageVault::new(BlobStore::new(self.dir.path()), self.dir.path())
        }

        async fn import(&self, bytes: Vec<u8>, name: &str) -> Result<Manifest, ImportError> {
            let vault = self.vault();
            let name = name.to_owned();
            on_lane(self.tokens.durability_io, &CancellationToken::new(), move |lane| vault.import(lane, &bytes, &name, &Cancel::default())).await.unwrap()
        }

        async fn lookup(&self, original: &str) -> Lookup {
            let vault = self.vault();
            let original = original.to_owned();
            on_lane(self.tokens.durability_io, &CancellationToken::new(), move |lane| vault.lookup(lane, &original)).await.unwrap()
        }

        async fn read(&self, manifest: Manifest, choice: Choice) -> Result<Arc<[u8]>, ReadError> {
            let vault = self.vault();
            on_lane(self.tokens.durability_io, &CancellationToken::new(), move |lane| vault.bytes_for(lane, &manifest, choice)).await.unwrap()
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_import_is_validated_once_and_a_restart_or_repeat_never_decodes() {
        let world = World::new();
        let png = picture(Format::Png, 30, 20);
        let first = world.import(png.clone(), "a.png").await.unwrap();
        assert_eq!(global().stats().decodes, 1);
        // A restart is a new vault over the same data dir; the verdict is read, not recomputed.
        let again = world.import(png.clone(), "other-name.png").await.unwrap();
        assert_eq!(again, first, "the first record stands");
        assert_eq!(global().stats().decodes, 1, "zero decodes on the repeat");
        let facts = ImageVault::facts(&first).unwrap();
        assert_eq!((facts.kind(), facts.frames()), (ImageKind::Png, 1));
        assert_eq!(&*world.read(first, Choice::Original).await.unwrap(), &png[..]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_tiff_is_kept_with_a_decodable_png_rendition() {
        let world = World::new();
        let manifest = world.import(picture(Format::Tiff, 40, 30), "scan.tif").await.unwrap();
        let png = world.read(manifest.clone(), Choice::Rendition).await.unwrap();
        assert_eq!(Format::sniff(&png), Some(Format::Png));
        let original = world.read(manifest, Choice::Original).await.unwrap();
        assert_eq!(Format::sniff(&original), Some(Format::Tiff));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_picture_accepted_under_version_3_is_accepted_again_when_revalidated() {
        let world = World::new();
        for format in [Format::Png, Format::Jpeg, Format::Gif, Format::Webp, Format::Tiff, Format::Avif] {
            let accepted = world.import(picture(format, 40, 30), "picture").await.unwrap();
            assert!(matches!(accepted.outcome, Outcome::Accepted { .. }), "{format:?}");
            // The verdict as version 3 recorded it, and no current one.
            let vault = world.vault();
            let older = Manifest { validator_version: 3, ..accepted.clone() };
            std::fs::write(vault.manifest_path(&accepted.original, 3), older.encode()).unwrap();
            std::fs::remove_file(vault.manifest_path(&accepted.original, VALIDATOR_VERSION)).unwrap();
            assert_eq!(world.lookup(&accepted.original).await, Lookup::Stale { version: 3 }, "{format:?}");
            // Validated again from the stored original, as a stale reference is.
            let reference = accepted.original.clone();
            let again = on_lane(world.tokens.durability_io, &CancellationToken::new(), move |lane| {
                vault.import_blob_ref(lane, &reference, "picture", &Cancel::default())
            })
            .await
            .unwrap()
            .unwrap();
            assert_eq!((again.validator_version, &again.outcome), (VALIDATOR_VERSION, &accepted.outcome), "{format:?}");
        }
    }

    /// `jpeg` with an EXIF segment that gives `orientation`.
    fn oriented(jpeg: &[u8], orientation: u8) -> Vec<u8> {
        let mut segment = b"\xFF\xE1\0\x22Exif\0\0MM\0*\0\0\0\x08".to_vec();
        segment.extend_from_slice(&[0, 1, 0x01, 0x12, 0, 3, 0, 0, 0, 1, 0, orientation, 0, 0, 0, 0, 0, 0]);
        [&jpeg[..2], &segment, &jpeg[2..]].concat()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn only_a_picture_whose_rendition_lies_on_its_side_is_validated_again_from_version_4() {
        let world = World::new();
        let photo = picture(Format::Jpeg, 2100, 20);
        let cases = [
            ("upright, with a rendition", photo.clone(), true),
            ("png with a rendition", picture(Format::Png, 2100, 20), true),
            ("tiff", picture(Format::Tiff, 40, 30), true),
            ("on its side, sent as it is", oriented(&picture(Format::Jpeg, 40, 30), 6), true),
            ("on its side, with a rendition", oriented(&photo, 6), false),
        ];
        for (name, bytes, stands) in cases {
            let accepted = world.import(bytes.clone(), "picture").await.unwrap();
            let current = world.vault().manifest_path(&accepted.original, VALIDATOR_VERSION);
            let older = Manifest { validator_version: 4, ..accepted.clone() };
            std::fs::write(world.vault().manifest_path(&accepted.original, 4), older.encode()).unwrap();
            std::fs::remove_file(&current).unwrap();
            let decodes = global().stats().decodes;
            let expected = if stands { Lookup::Found(accepted.clone()) } else { Lookup::Stale { version: 4 } };
            assert_eq!(world.lookup(&accepted.original).await, expected, "{name}");
            assert_eq!(current.exists(), stands, "{name}: carried over once");
            assert_eq!(world.import(bytes, "picture").await.unwrap(), accepted, "{name}");
            assert_eq!(global().stats().decodes - decodes, u64::from(!stands), "{name}");
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_permanent_refusal_is_recorded_and_not_revalidated() {
        let world = World::new();
        let mut bad = picture(Format::Png, 64, 64);
        bad.truncate(bad.len() / 2);
        let bad_len = bad.len() as u64;
        let first = world.import(bad.clone(), "broken.png").await.unwrap();
        assert!(matches!(first.outcome, Outcome::Refused { .. }));
        let decodes = global().stats().decodes;
        assert_eq!(world.import(bad, "broken.png").await.unwrap(), first);
        assert_eq!(global().stats().decodes, decodes);
        assert!(world.read(first.clone(), Choice::Original).await.is_err(), "no bytes are served for a refused original");
        // The original is nevertheless kept, for a later validator or a replacement decision.
        let (blobs, digest) = (BlobStore::new(world.dir.path()), digest_of_reference(&first.original).unwrap());
        let kept = on_lane(world.tokens.durability_io, &CancellationToken::new(), move |lane| blobs.len(lane, &digest)).await.unwrap();
        assert!(matches!(kept, Ok(Some(len)) if len == bad_len));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_missing_rendition_blob_is_republished_and_a_damaged_manifest_is_rewritten() {
        let world = World::new();
        let tiff = picture(Format::Tiff, 20, 20);
        let manifest = world.import(tiff.clone(), "t.tif").await.unwrap();
        let Outcome::Accepted { rendition: Some(r), .. } = &manifest.outcome else { panic!("rendition expected") };
        let blob = BlobStore::new(world.dir.path()).path(&digest_of_reference(&r.digest).unwrap());
        std::fs::remove_file(&blob).unwrap();
        let repaired = world.import(tiff.clone(), "t.tif").await.unwrap();
        assert_eq!(repaired.outcome, manifest.outcome);
        assert!(blob.exists(), "the rendition was published again");
        // An interrupted import: the manifest is gone (or torn) while the blobs stay.
        let path = world.vault().manifest_path(&manifest.original, VALIDATOR_VERSION);
        std::fs::write(&path, b"torn").unwrap();
        assert_eq!(world.lookup(&manifest.original).await, Lookup::Damaged);
        assert_eq!(world.import(tiff, "t.tif").await.unwrap().outcome, manifest.outcome);
        assert!(matches!(world.lookup(&manifest.original).await, Lookup::Found(_)));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn fifty_equal_concurrent_imports_share_one_validation() {
        let world = Arc::new(World::new());
        let png = picture(Format::Png, 48, 48);
        let tasks: Vec<_> = (0..50)
            .map(|_| {
                let (world, png) = (Arc::clone(&world), png.clone());
                tokio::spawn(async move { world.import(png, "same.png").await.unwrap() })
            })
            .collect();
        let mut results = Vec::new();
        for task in tasks {
            results.push(task.await.unwrap());
        }
        assert!(results.windows(2).all(|w| w[0] == w[1]));
        assert!(global().stats().decodes <= 3, "decodes: {}", global().stats().decodes);
        assert_eq!(global().stats().max_simultaneous_workers, 1);
    }

    fn heic_bytes() -> Vec<u8> {
        let mut heic = vec![0, 0, 0, 24, b'f', b't', b'y', b'p', b'h', b'e', b'i', b'c', 0, 0, 0, 0, b'm', b'i', b'f', b'1', b'h', b'e', b'i', b'c'];
        heic.extend_from_slice(&[0; 64]);
        heic
    }

    async fn heic_import(world: &World, codec: Arc<dyn HeicCodecDyn>) -> Manifest {
        let vault = world.vault().with_codec(codec);
        on_lane(world.tokens.durability_io, &CancellationToken::new(), move |lane| vault.import(lane, &heic_bytes(), "scan.heic", &Cancel::default()))
            .await
            .unwrap()
            .unwrap()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_heic_the_os_decodes_goes_to_gemini_as_itself_and_elsewhere_as_its_jpeg_rendition() {
        use mixdog_image_egress::Column;
        use mixdog_image_egress::InputImagePolicy;
        use mixdog_imaging::os_heic::fakes::Fixed;
        let world = World::new();
        let data = (0..200 * 100).flat_map(|i| [(i % 251) as u8, 40, 90, 255]).collect();
        let manifest = heic_import(&world, Arc::new(Fixed(Raster { width: 200, height: 100, has_alpha: true, data }))).await;
        let facts = manifest.facts().expect("accepted");
        assert_eq!(facts.kind(), ImageKind::Heic);
        for (column, want) in [
            (Column::Gemini, Choice::Original),
            (Column::Messages, Choice::Rendition),
            (Column::Responses, Choice::Rendition),
            (Column::Chat, Choice::Rendition),
            (Column::Inline, Choice::Rendition),
        ] {
            let choice = mixdog_image_egress::decide::decide_local(&test_origin(), &facts, &InputImagePolicy::for_column(column)).unwrap();
            assert_eq!(choice, want, "{column:?}");
        }
        let jpeg = world.read(manifest.clone(), Choice::Rendition).await.unwrap();
        assert_eq!(Format::sniff(&jpeg), Some(Format::Jpeg));
        assert_eq!(&*world.read(manifest, Choice::Original).await.unwrap(), &heic_bytes()[..], "the original is kept");
    }

    fn test_origin() -> mixdog_image_egress::Origin {
        mixdog_image_egress::Origin {
            session: "s".into(),
            branch: "b".into(),
            message_id: "m".into(),
            role: mixdog_image_egress::Role::User,
            tool_call_id: None,
            part_path: vec![0, 0],
            display_name: "scan.heic".into(),
            turn: 1,
            tool_label: None,
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_heic_with_no_codec_or_a_failing_one_is_a_recorded_refusal_in_plain_words() {
        use mixdog_imaging::os_heic::fakes::FailsMidDecode;
        use mixdog_imaging::os_heic::fakes::NoDecoder;
        let world = World::new();
        for codec in [Arc::new(NoDecoder) as Arc<dyn HeicCodecDyn>, Arc::new(FailsMidDecode)] {
            let manifest = heic_import(&world, codec).await;
            let Outcome::Refused { text } = &manifest.outcome else { panic!("refusal expected") };
            assert!(text.contains("HEIC image") && text.contains("cannot read it") && text.contains("convert it to JPEG or PNG"), "{text}");
            assert!(manifest.facts().is_none());
            // Remove the recorded verdict so the next codec is consulted.
            std::fs::remove_file(world.vault().manifest_path(&manifest.original, VALIDATOR_VERSION)).unwrap();
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[allow(clippy::disallowed_methods, reason = "test fixture mutates and deletes manifest and blobs on disk")]
    async fn cached_bytes_reuse_the_same_arc_and_still_detect_missing_or_corrupted_blobs() {
        let world = World::new();
        let vault = world.vault();
        let tiff = picture(Format::Tiff, 24, 20);
        let manifest = on_lane(world.tokens.durability_io, &CancellationToken::new(), {
            let (vault, tiff) = (vault.clone(), tiff.clone());
            move |lane| vault.import(lane, &tiff, "scan.tif", &Cancel::default())
        })
        .await
        .unwrap()
        .unwrap();

        let read = |vault: ImageVault, manifest: Manifest, choice: Choice| {
            let durability = world.tokens.durability_io;
            async move { on_lane(durability, &CancellationToken::new(), move |lane| vault.bytes_for(lane, &manifest, choice)).await.unwrap() }
        };

        // Repeated reads on a shared vault reuse the cached Arc<[u8]> for both Original and Rendition.
        let orig_1 = read(vault.clone(), manifest.clone(), Choice::Original).await.unwrap();
        let orig_2 = read(vault.clone(), manifest.clone(), Choice::Original).await.unwrap();
        assert!(Arc::ptr_eq(&orig_1, &orig_2), "repeat read must reuse cached Arc<[u8]>");

        let rend_1 = read(vault.clone(), manifest.clone(), Choice::Rendition).await.unwrap();
        let rend_2 = read(vault.clone(), manifest.clone(), Choice::Rendition).await.unwrap();
        assert!(Arc::ptr_eq(&rend_1, &rend_2), "repeat rendition read must reuse cached Arc<[u8]>");
        assert_eq!(vault.cache_stats().0, 2);

        // Re-publishing via `store_blobs` (after removing the manifest) immediately invalidates cached entries.
        std::fs::remove_file(vault.manifest_path(&manifest.original, VALIDATOR_VERSION)).unwrap();
        let _republished = on_lane(world.tokens.durability_io, &CancellationToken::new(), {
            let (vault, tiff) = (vault.clone(), tiff.clone());
            move |lane| vault.import(lane, &tiff, "scan.tif", &Cancel::default())
        })
        .await
        .unwrap()
        .unwrap();
        assert_eq!(vault.cache_stats(), (0, 0), "store_blobs must invalidate cached entries using the same key format");
        let orig_reloaded = read(vault.clone(), manifest.clone(), Choice::Original).await.unwrap();
        let rend_reloaded = read(vault.clone(), manifest.clone(), Choice::Rendition).await.unwrap();
        assert!(!Arc::ptr_eq(&orig_1, &orig_reloaded));
        assert!(!Arc::ptr_eq(&rend_1, &rend_reloaded));
        assert_eq!(vault.cache_stats().0, 2);

        // Bytes nothing read for a while are let go of, and read from disk again.
        drop_unused_bytes(Duration::from_secs(3600));
        assert_eq!(vault.cache_stats().0, 2);
        drop_unused_bytes(Duration::ZERO);
        assert_eq!(vault.cache_stats(), (0, 0));
        assert_eq!(read(vault.clone(), manifest.clone(), Choice::Original).await.unwrap(), orig_reloaded);
        assert_eq!(read(vault.clone(), manifest.clone(), Choice::Rendition).await.unwrap(), rend_reloaded);

        // Truncating/corrupting the cached blob on disk is detected as Corrupt and evicts the cache entry.
        let orig_blob = BlobStore::new(world.dir.path()).path(&digest_of_reference(&manifest.original).unwrap());
        std::fs::write(&orig_blob, b"corrupted").unwrap();
        assert_eq!(read(vault.clone(), manifest.clone(), Choice::Original).await.unwrap_err(), ReadError::Corrupt);
        assert_eq!(vault.cache_stats().0, 1);

        // Deleting a cached rendition blob on disk is detected as Missing and evicts the cache entry.
        let Outcome::Accepted { rendition: Some(r), .. } = &manifest.outcome else { panic!("rendition expected") };
        let rend_blob = BlobStore::new(world.dir.path()).path(&digest_of_reference(&r.digest).unwrap());
        std::fs::remove_file(&rend_blob).unwrap();
        assert_eq!(read(vault.clone(), manifest.clone(), Choice::Rendition).await.unwrap_err(), ReadError::Missing);
        assert_eq!(vault.cache_stats(), (0, 0));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn byte_cache_enforces_lru_entry_and_byte_budgets() {
        let world = World::new();
        let png_a = picture(Format::Png, 16, 16);
        let png_b = picture(Format::Png, 20, 16);
        let png_c = picture(Format::Png, 24, 16);
        let a = world.import(png_a.clone(), "a.png").await.unwrap();
        let b = world.import(png_b.clone(), "b.png").await.unwrap();
        let c = world.import(png_c.clone(), "c.png").await.unwrap();

        let read = |vault: ImageVault, manifest: Manifest| {
            let durability = world.tokens.durability_io;
            async move { on_lane(durability, &CancellationToken::new(), move |lane| vault.bytes_for(lane, &manifest, Choice::Original)).await.unwrap() }
        };

        // Entry cap = 2: insert A, insert B, touch A (so B is LRU), insert C -> B is evicted, A and C remain.
        let entry_capped = world.vault().with_cache_limits(2, 64 * 1024 * 1024);
        let a1 = read(entry_capped.clone(), a.clone()).await.unwrap();
        let b1 = read(entry_capped.clone(), b.clone()).await.unwrap();
        let a2 = read(entry_capped.clone(), a.clone()).await.unwrap();
        assert!(Arc::ptr_eq(&a1, &a2));
        let _c1 = read(entry_capped.clone(), c.clone()).await.unwrap();
        assert_eq!(entry_capped.cache_stats().0, 2);
        let a3 = read(entry_capped.clone(), a.clone()).await.unwrap();
        assert!(Arc::ptr_eq(&a1, &a3), "recently used A must remain cached");
        let b2 = read(entry_capped.clone(), b.clone()).await.unwrap();
        assert!(!Arc::ptr_eq(&b1, &b2), "least-recently used B must have been evicted");

        // Byte budget fits only one image at a time: inserting a second evicts the first.
        let budget = png_a.len().max(png_b.len());
        let byte_capped = world.vault().with_cache_limits(64, budget);
        let ba1 = read(byte_capped.clone(), a.clone()).await.unwrap();
        assert_eq!(byte_capped.cache_stats(), (1, png_a.len()));
        let _bb1 = read(byte_capped.clone(), b.clone()).await.unwrap();
        assert_eq!(byte_capped.cache_stats(), (1, png_b.len()));
        let ba2 = read(byte_capped.clone(), a.clone()).await.unwrap();
        assert!(!Arc::ptr_eq(&ba1, &ba2), "byte budget eviction must drop the prior entry");
    }
}
