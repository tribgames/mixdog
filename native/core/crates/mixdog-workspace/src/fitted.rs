#![allow(
    clippy::disallowed_types,
    reason = "blocking file bodies run only as lane jobs (lanes::run_fallible); the service never calls them on an async thread"
)]
//! A picture as a paired phone's screen shows it, in the answer that says what the file is: nothing else is asked for before it is
//! seen. The original crosses only when the phone asks for it (a zoom past the fitted size, a download).

use std::path::Path;
use std::sync::LazyLock;
use std::sync::Mutex;
use std::sync::PoisonError;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use mixdog_imaging::cache::ByteLru;
use mixdog_imaging::cache::CacheKey;
use serde::Deserialize;
use serde_json::Value;
use serde_json::json;
use sha2::Digest;
use sha2::Sha256;

use crate::error::WsResult;
use crate::preview::Window;
use crate::preview::whole;

/// A file up to this size goes as it is.
const OWN_MAX_BYTES: u64 = 128 * 1024;
/// The largest file read whole to be fitted.
const READ_MAX_BYTES: u64 = 64 * 1024 * 1024;
/// The largest side a phone's box may have.
const SIDE_MAX: u32 = 4096;
const CACHE_MAX_BYTES: usize = 32 * 1024 * 1024;
/// How many versions are remembered as left to their original.
const LEFT_MAX: usize = 4096;

/// What a phone asks of a picture: one inside `width` x `height` pixels, unless it holds the one of the version `known` already.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct FitAsk {
    pub width: u32,
    pub height: u32,
    #[serde(default)]
    pub known: Option<String>,
}

#[derive(Clone)]
struct Shown {
    /// The size the original is drawn at.
    size: Option<(u32, u32)>,
    /// Whether `data` is the fitted picture (WebP), or the file's own bytes.
    fitted: bool,
    data: std::sync::Arc<Vec<u8>>,
}

static CACHE: LazyLock<Mutex<ByteLru<Shown>>> = LazyLock::new(|| Mutex::new(ByteLru::new(CACHE_MAX_BYTES)));
/// The versions left to their original, whatever screen asks: none is read and made again to be given up again.
static LEFT: LazyLock<Mutex<ByteLru<()>>> = LazyLock::new(|| Mutex::new(ByteLru::new(LEFT_MAX)));

fn key_of(version: &str, ask: &FitAsk) -> CacheKey {
    Sha256::digest(format!("{version}\0{}\0{}", ask.width, ask.height)).into()
}

fn cached<V: Clone>(cache: &Mutex<ByteLru<V>>, key: &CacheKey) -> Option<V> {
    cache.lock().unwrap_or_else(PoisonError::into_inner).get(key)
}

/// Adds to `answer`, which describes the picture `file` as `stamp` has it, its bytes for the screen `ask` names: `data` (base64),
/// `fitted` with their type when they are not the file's own, and `width` and `height` of the original. A picture that cannot be
/// fitted, or would not cross smaller, is left to its original; one that changed since `stamp` is refused as changed.
pub(crate) fn add(file: &mut std::fs::File, absolute: &Path, stamp: &Window, ask: &FitAsk, answer: &mut Value) -> WsResult<()> {
    let version = stamp.version();
    if stamp.size > READ_MAX_BYTES || ask.known.as_deref() == Some(version.as_str()) {
        return Ok(());
    }
    let ask = FitAsk { width: ask.width.clamp(1, SIDE_MAX), height: ask.height.clamp(1, SIDE_MAX), known: None };
    let (key, left) = (key_of(&version, &ask), Sha256::digest(&version).into());
    if cached(&LEFT, &left).is_some() {
        return Ok(());
    }
    let shown = match cached(&CACHE, &key) {
        Some(shown) => shown,
        None => {
            let bytes = whole(file, absolute, stamp)?;
            if bytes.len() as u64 != stamp.size {
                return Ok(());
            }
            let Some(shown) = shown_of(bytes, &ask) else {
                LEFT.lock().unwrap_or_else(PoisonError::into_inner).insert(left, &(), 1);
                return Ok(());
            };
            CACHE.lock().unwrap_or_else(PoisonError::into_inner).insert(key, &shown, shown.data.len());
            shown
        }
    };
    if let Some((width, height)) = shown.size {
        answer["width"] = json!(width);
        answer["height"] = json!(height);
    }
    if shown.fitted {
        answer["fitted"] = json!("image/webp");
    }
    answer["data"] = json!(BASE64.encode(shown.data.as_slice()));
    Ok(())
}

fn shown_of(bytes: Vec<u8>, ask: &FitAsk) -> Option<Shown> {
    if bytes.len() as u64 <= OWN_MAX_BYTES {
        return Some(Shown { size: mixdog_imaging::drawn_size(&bytes), fitted: false, data: bytes.into() });
    }
    let picture = mixdog_imaging::still::encode_fitted(&bytes, ask.width, ask.height)?;
    (picture.data.len() < bytes.len()).then(|| Shown { size: Some((picture.width, picture.height)), fitted: true, data: picture.data.into() })
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use super::*;
    use crate::preview::READING;
    use crate::preview::preview_file;
    use crate::preview::preview_range;

    const ASK: FitAsk = FitAsk { width: 100, height: 100, known: None };

    /// Bytes and version belong together: a file overwritten in place just as it is read is answered, and remembered, as the bytes
    /// and the version it has then.
    #[test]
    fn a_picture_overwritten_while_it_is_read_is_answered_in_one_version() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::pathguard::canonical(dir.path()).unwrap();
        let path = root.join("a.png");
        let overwritten = |with: &'static [u8]| {
            std::fs::write(&path, b"old").unwrap();
            let mut left = Some(with);
            READING.set(Some(Box::new(move |read: &Path| {
                if let Some(bytes) = left.take() {
                    std::fs::write(read, bytes).unwrap();
                }
            })));
        };
        overwritten(b"rewritten");
        let shown = preview_file(&root, "a.png", Some(&ASK), None).unwrap();
        let read = preview_range(&root, "a.png", 0, 100).unwrap();
        assert_eq!((&shown["data"], shown["data"].as_str()), (&read["data"], Some(BASE64.encode("rewritten").as_str())));
        assert_eq!((&shown["version"], &shown["size"], &shown["mtimeMs"]), (&read["version"], &read["size"], &read["mtimeMs"]));
        let version = crate::ident::file_version(&std::fs::File::open(&path).unwrap()).unwrap();
        assert_eq!(shown["mediaVersion"], crate::transfer::version_string(&version));
        assert_eq!(preview_file(&root, "a.png", Some(&ASK), None).unwrap(), shown, "as it is remembered");

        overwritten(b"rewritten again");
        let read = preview_range(&root, "a.png", 0, 100).unwrap();
        assert_eq!((&read["data"], &read["size"]), (&json!(BASE64.encode("rewritten again")), &json!(15)));
        READING.set(None);
    }

    /// A picture left to its original is read once for a version, whatever box asks; one too large to be fitted is not read at all.
    #[test]
    fn a_picture_that_is_not_fitted_is_not_read_for_it_again() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::pathguard::canonical(dir.path()).unwrap();
        std::fs::write(root.join("drawn.bmp"), vec![b' '; OWN_MAX_BYTES as usize + 1]).unwrap();
        std::fs::File::create(root.join("huge.png")).unwrap().set_len(READ_MAX_BYTES + 1).unwrap();
        let reads = Rc::new(Cell::new(0));
        let counted = reads.clone();
        READING.set(Some(Box::new(move |_: &Path| counted.set(counted.get() + 1))));
        for (name, width, read) in [("huge.png", 100, 0), ("drawn.bmp", 100, 1), ("drawn.bmp", 100, 1), ("drawn.bmp", 300, 1)] {
            let answer = preview_file(&root, name, Some(&FitAsk { width, ..ASK }), None).unwrap();
            assert!(answer.get("data").is_none() && answer["mediaVersion"].is_string());
            assert_eq!(reads.get(), read, "{name} {width}");
        }
        READING.set(None);
    }
}
