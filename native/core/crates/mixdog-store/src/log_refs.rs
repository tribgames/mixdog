//! What one log file names outside itself, for telling what a session alone holds: blobs, tool results, media assets, and the
//! session it was forked from. A reading of the bytes, not of the records: it may name more than a record does, never less.

use std::collections::BTreeSet;
use std::io;
use std::io::BufRead;
use std::path::Path;

use mixdog_fsio::File;
use mixdog_fsio::ReadProof;

/// A SHA-256 as its bytes.
pub type DigestKey = [u8; 32];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LogRefs {
    /// The session whose log this one goes on from.
    pub base: Option<String>,
    /// The blobs that are a record's own slot (FORMAT.md §4.2) of a kind the collector takes back, with their sizes.
    pub slots: BTreeSet<(DigestKey, u64)>,
    /// Every blob named, the slots and attachments included.
    pub digests: BTreeSet<DigestKey>,
    /// The folders of `tool-results` named, as [`crate::offload_sources::segment_key`] compares them.
    pub results: BTreeSet<String>,
    /// The media assets named.
    pub assets: BTreeSet<String>,
}

impl LogRefs {
    pub fn add(&mut self, other: Self) {
        self.base = self.base.take().or(other.base);
        self.slots.extend(other.slots);
        self.digests.extend(other.digests);
        self.results.extend(other.results);
        self.assets.extend(other.assets);
    }
}

/// The kinds of records whose slot the blob collector takes back once nothing names it (`blob_gc::is_reclaimable_slot_blob`).
const SLOT_KINDS: [&[u8]; 5] = [b"session", b"meta", b"checkpoint", b"compacted", b"model_switch"];

/// What the log file at `path` names. Reports progress to the lane as it goes.
pub fn read(proof: &impl ReadProof, path: &Path) -> io::Result<LogRefs> {
    let mut lines = io::BufReader::with_capacity(256 * 1024, File::open(proof, path)?);
    let (mut refs, mut line) = (LogRefs::default(), Vec::new());
    loop {
        line.clear();
        if lines.read_until(b'\n', &mut line)? == 0 {
            return Ok(refs);
        }
        mixdog_rt::job_progress();
        read_line(&line, &mut refs);
    }
}

fn read_line(line: &[u8], refs: &mut LogRefs) {
    let kind = after(line, b"{\"k\":\"").map(|at| text(&line[at..], |b| b != b'"'));
    let own_slots = kind.is_some_and(|kind| SLOT_KINDS.contains(&kind));
    if kind == Some(b"session") {
        refs.base = refs.base.take().or_else(|| base_of(line));
    }
    for (at, byte) in line.iter().enumerate() {
        let (before, rest) = (&line[..at], &line[at + 1..]);
        match byte {
            b':' if before.ends_with(b"sha256") => {
                if let Some(key) = digest_at(rest) {
                    refs.digests.insert(key);
                    if own_slots && before.ends_with(b"\"blob\":{\"digest\":\"sha256") {
                        refs.slots.insert((key, bytes_of(&rest[64..])));
                    }
                }
            }
            b'f' if before.ends_with(b"attachmentRe") => refs.digests.extend(digest_at(value(rest))),
            b'd' if before.ends_with(b"assetI") => {
                let id = text(value(rest), |b| b.is_ascii_hexdigit() || b == b'-');
                if id.len() == 36 {
                    refs.assets.insert(String::from_utf8_lossy(id).into_owned());
                }
            }
            b's' | b'S' if before.len() >= 11 && before[before.len() - 11..].eq_ignore_ascii_case(b"tool-result") => {
                let separators = text(rest, |b| b == b'/' || b == b'\\');
                let rest = &rest[separators.len()..];
                let name = text(rest, |b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
                if !separators.is_empty() && !name.is_empty() && rest.get(name.len()).is_some_and(|b| matches!(b, b'/' | b'\\')) {
                    refs.results.insert(crate::offload_sources::segment_key(&String::from_utf8_lossy(name)));
                }
            }
            _ => {}
        }
    }
}

fn after(line: &[u8], mark: &[u8]) -> Option<usize> {
    // The frame's head is a few numbers.
    line[..line.len().min(256)].windows(mark.len()).position(|found| found == mark).map(|at| at + mark.len())
}

fn text(bytes: &[u8], of: impl Fn(u8) -> bool) -> &[u8] {
    &bytes[..bytes.iter().position(|b| !of(*b)).unwrap_or(bytes.len())]
}

/// Where the string value of a key begins, the key's end and the value's quote passed over, escaped or not.
fn value(rest: &[u8]) -> &[u8] {
    &rest[text(&rest[..rest.len().min(16)], |b| matches!(b, b'"' | b'\\' | b':' | b' ')).len()..]
}

fn digest_at(bytes: &[u8]) -> Option<DigestKey> {
    let hex = bytes.get(..64)?;
    let mut key = [0u8; 32];
    for (at, pair) in hex.chunks_exact(2).enumerate() {
        let digit = |b: u8| match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            _ => None,
        };
        key[at] = digit(pair[0])? << 4 | digit(pair[1])?;
    }
    Some(key)
}

/// The digest as the 64 hex digits of its blob's name.
pub fn hex_of(key: &DigestKey) -> String {
    key.iter().map(|b| format!("{b:02x}")).collect()
}

/// [`hex_of`] read back.
pub fn key_of(hex: &str) -> Option<DigestKey> {
    (hex.len() == 64).then(|| digest_at(hex.as_bytes())).flatten()
}

/// The size a blob descriptor states after its digest.
fn bytes_of(rest: &[u8]) -> u64 {
    let Some(at) = rest.get(..32).unwrap_or(rest).windows(8).position(|found| found == b"\"bytes\":") else { return 0 };
    String::from_utf8_lossy(text(&rest[at + 8..], |b| b.is_ascii_digit())).parse().unwrap_or(0)
}

fn base_of(line: &[u8]) -> Option<String> {
    let at = line.windows(18).position(|found| found == b"\"base\":{\"session\":")? + 18;
    let id = text(value(&line[at..]), |b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    (!id.is_empty()).then(|| String::from_utf8_lossy(id).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refs(lines: &[&str]) -> LogRefs {
        let mut refs = LogRefs::default();
        for line in lines {
            read_line(format!("0000000000000000 0000011e 1f64e970 339018f3 {line}\n").as_bytes(), &mut refs);
        }
        refs
    }

    #[test]
    fn a_log_names_its_base_its_slots_and_all_else_it_refers_to() {
        let hex = |c: char| c.to_string().repeat(64);
        let asset = "0a1b2c3d-0000-4000-8000-000000000001";
        let named = refs(&[
            &format!(
                r#"{{"k":"session","v":2,"id":"b","log_id":"L","header":{{"blob":{{"digest":"sha256:{}","bytes":20000,"mediaType":"application/json"}}}},"base":{{"session":"sess_a","log_id":"L"}}}}"#,
                hex('a')
            ),
            &format!(
                r#"{{"k":"item","iid":"i","refs":["sha256:{0}"],"body":{{"blob":{{"digest":"sha256:{0}","bytes":30000,"mediaType":"application/json"}}}}}}"#,
                hex('b')
            ),
            &format!(
                r#"{{"k":"item","body":{{"inline":{{"attachmentRef":"{}","text":"C:\\d\\tool-results\\sess_a\\x.txt","out":"{{\"assetId\":\"{asset}\"}}"}}}}}}"#,
                hex('c')
            ),
            &format!(r#"{{"k":"checkpoint","state":{{"inline":{{"header_blobs":{{"t":{{"digest":"sha256:{}","bytes":9}}}}}}}}}}"#, hex('d')),
        ]);
        let key = |c: char| key_of(&hex(c)).unwrap();
        assert_eq!(named.base.as_deref(), Some("sess_a"));
        assert_eq!(named.slots.into_iter().collect::<Vec<_>>(), [(key('a'), 20000)], "an item's body and a header value are not taken back");
        assert_eq!(named.digests.into_iter().collect::<Vec<_>>(), ['a', 'b', 'c', 'd'].map(key));
        assert_eq!(named.results.into_iter().collect::<Vec<_>>(), ["sess_a"]);
        assert_eq!(named.assets.into_iter().collect::<Vec<_>>(), [asset]);
    }

    #[test]
    fn text_that_only_looks_like_a_reference_names_nothing() {
        let named = refs(&[r#"{"k":"item","body":{"inline":"sha256:abc, tool-results/ and tool-results/x, assetId: none, attachmentRef"}}"#]);
        assert_eq!(named, LogRefs::default());
        assert_eq!(hex_of(&key_of(&"0f".repeat(32)).unwrap()), "0f".repeat(32));
    }
}
