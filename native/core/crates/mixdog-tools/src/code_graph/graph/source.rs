//! A node's source read from disk and verified against the digest its record was parsed from.

use super::measure::source_entry_bytes;
use super::*;

/// A file's source as a query reads it: the text, and its lines once something asks for them.
pub(in crate::code_graph) struct Source {
    text: String,
    lines: OnceLock<Vec<String>>,
}

impl Source {
    fn new(text: String) -> Self {
        Self { text, lines: OnceLock::new() }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn lines(&self) -> &[String] {
        self.lines.get_or_init(|| split_lines(&self.text))
    }
}

#[cfg(test)]
pub(in crate::code_graph) fn has_forced_mismatches() -> bool {
    FORCED_MISMATCHES.with(|left| left.get() > 0)
}

#[cfg(not(test))]
pub(in crate::code_graph) fn has_forced_mismatches() -> bool {
    false
}

#[cfg(test)]
fn forced_mismatch() -> bool {
    FORCED_MISMATCHES.with(|left| {
        let forced = left.get() > 0;
        left.set(left.get().saturating_sub(1));
        forced
    })
}

#[cfg(not(test))]
fn forced_mismatch() -> bool {
    false
}

pub(in crate::code_graph) fn split_lines(text: &str) -> Vec<String> {
    text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l).to_string()).collect()
}

/// `(size, mtime_ns)` of a file, from one metadata call.
pub(super) fn stamp_of(meta: &std::fs::Metadata) -> Option<(u64, u64)> {
    let nanos = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos();
    Some((meta.len(), u64::try_from(nanos).ok()?))
}

#[inline]
fn is_regular_file_meta(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return false;
        }
    }
    meta.is_file()
}

/// Open a source within `canonical_root` with minimal syscalls; refuse non-normal components,
/// symlinks/reparse points, and raced links by checking the open handle directly.
fn open_source_raw(canonical_root: &Path, rel: &Path) -> Option<(mixdog_fsio::File, PathBuf)> {
    let mut path = canonical_root.to_path_buf();
    for component in rel.components() {
        let std::path::Component::Normal(name) = component else { return None };
        path.push(name);
    }
    let mut options = mixdog_fsio::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(&mixdog_fsio::Unlaned, &path).ok()?;
    Some((file, path))
}

fn source_here(file: &mixdog_fsio::File, path: &Path) -> bool {
    use mixdog_workspace::ident::{handle_path, is_current_regular_leaf, names_equal};
    let file = file.as_std();
    handle_path(file).is_ok_and(|p| names_equal(p.as_os_str(), path.as_os_str())) && is_current_regular_leaf(file, path)
}

impl Node {
    /// The file's source, read from disk for an answer. The file must still be as
    /// the graph was built from it; when it is not, the graph is marked stale (the caller builds again) and the read
    /// is empty.
    pub fn read(&self) -> Arc<Source> {
        let source = self.load();
        self.note_read(&source.text);
        source
    }

    fn load(&self) -> Arc<Source> {
        if self.fingerprint.is_none() || !self.parse_error.is_empty() {
            return Arc::new(Source::new(String::new()));
        }
        let Some(bytes) = self.verified_source() else { return Arc::new(Source::new(String::new())) };
        self.source_from_verified(bytes)
    }

    /// The digest is an identity for parsed bytes, not an access check. Even a cache hit
    /// must still open the current regular file and prove that it holds that digest.
    fn verified_source(&self) -> Option<Vec<u8>> {
        let mut bytes = Vec::new();
        self.verify_source_into(&mut bytes, true).then_some(bytes)
    }

    pub(super) fn verify_source_into(&self, bytes: &mut Vec<u8>, for_body: bool) -> bool {
        #[cfg(test)]
        VERIFIED_READS.with(|n| n.set(n.get() + 1));
        bytes.clear();
        // The size the record was parsed at: a read into a growing buffer would hold up to twice the text.
        if let Some((size, _)) = self.fingerprint {
            bytes.reserve_exact(size.min(MAX_FILE_BYTES) as usize);
        }
        let mut read = || -> Option<bool> {
            let (file, path) = open_source_raw(&self.origin.canonical_root, Path::new(&self.rel))?;
            if !is_regular_file_meta(&file.metadata(&mixdog_fsio::Unlaned).ok()?) {
                return Some(false);
            }
            (&file).take(MAX_FILE_BYTES + 1).read_to_end(bytes).ok()?;
            Some(bytes.len() as u64 <= MAX_FILE_BYTES && source_here(&file, &path) && digest_of(bytes) == self.digest && (!for_body || !forced_mismatch()))
        };
        let current = read().unwrap_or(false);
        if !current {
            self.origin.mark_stale(&self.rel);
        }
        current
    }

    fn source_from_verified(&self, bytes: Vec<u8>) -> Arc<Source> {
        Arc::new(Source::new(String::from_utf8(bytes).unwrap_or_default()))
    }

    /// Full call sites of the file (`None`: no call extraction ran for it), extracted from its
    /// verified source on demand (used by single-file `callees` for full receiver text and by
    /// `ENCLOSING_OVERFLOW` fallback).
    pub fn calls(&self) -> Option<Arc<Vec<CallInfo>>> {
        self.calls_with_source().map(|(calls, _)| calls)
    }

    /// Like [`calls`](Self::calls), returning the already-verified [`Source`] alongside the call sites.
    pub fn calls_with_source(&self) -> Option<(Arc<Vec<CallInfo>>, Arc<Source>)> {
        self.calls_bytes?;
        self.fingerprint?;
        let bytes = self.verified_source()?;
        let source = self.source_from_verified(bytes);
        let calls = self.calls_from_verified(&source)?;
        Some((calls, source))
    }

    /// Extracts full `CallInfo`s from an already-verified [`Source`].
    pub fn calls_from_verified(&self, source: &Source) -> Option<Arc<Vec<CallInfo>>> {
        self.calls_bytes?;
        self.fingerprint?;
        if source.text().is_empty() && self.fingerprint.is_some_and(|(size, _)| size > 0) {
            return None;
        }
        let calls = Arc::new(self.scan_lang.and_then(|scan| outline::extract(source.text(), self.lang, scan).calls).unwrap_or_default());
        Some(calls)
    }

    /// A query read this file: its source-cache entries enter the resident graph's runtime caches now (again after a
    /// prune cleared them), so a prune running meanwhile measures them where Node's would.
    fn note_read(&self, text: &str) {
        let Some(runtime) = self.runtime.get() else { return };
        let mut runtime = runtime.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if !runtime.sources.contains_key(&self.rel) {
            runtime.sources.insert(self.rel.clone(), source_entry_bytes(&self.rel, text));
        }
    }
}

/// The bytes of a file and the fingerprint they were read at, from one observation: the metadata before and after the read
/// must agree with each other and with the length read. `None`: the file changed while it was being read, the bytes may be
/// a mixture and are discarded.
pub(super) fn read_observed(canonical_root: &Path, rel: &Path) -> Option<(Vec<u8>, (u64, u64))> {
    let (file, path) = open_source_raw(canonical_root, rel)?;
    let before_meta = file.metadata(&mixdog_fsio::Unlaned).ok()?;
    if !is_regular_file_meta(&before_meta) {
        return None;
    }
    let before = stamp_of(&before_meta)?;
    if before.0 > MAX_FILE_BYTES {
        return None;
    }
    let mut bytes = Vec::with_capacity(before.0 as usize);
    (&file).take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes).ok()?;
    #[cfg(test)]
    AFTER_READ.with(|hook| {
        if let Some(hook) = hook.borrow_mut().as_mut() {
            hook();
        }
    });
    let after = stamp_of(&file.metadata(&mixdog_fsio::Unlaned).ok()?)?;
    (before == after && before.0 == bytes.len() as u64 && before.0 <= MAX_FILE_BYTES && source_here(&file, &path)).then_some((bytes, before))
}
