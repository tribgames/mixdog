//! What one log file names outside itself, for telling what a session alone holds: blobs, tool results, media assets, and the
//! session it was forked from. A reading of the bytes, not of the records: it may name more than a record does, never less.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::io;
use std::io::BufRead;
use std::path::Path;

use mixdog_fsio::File;
use mixdog_fsio::ReadProof;

/// A SHA-256 as its bytes.
pub type DigestKey = [u8; 32];

/// The session whose log another one goes on from, and how far: its records before `end`, and before `cut` those it goes on
/// from itself.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BaseRef {
    pub session: String,
    pub end: u64,
    pub cut: u64,
}

/// What is named by a record, each with the ordinal of the first that does.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LogRefs {
    pub base: Option<BaseRef>,
    /// Whether the last record that says so has the session deleted.
    pub deleted: Option<bool>,
    /// The blobs that are a record's own slot (FORMAT.md §4.2) of a kind the collector takes back, with their sizes.
    pub slots: BTreeSet<(DigestKey, u64)>,
    /// Every blob named, the slots and attachments included.
    pub digests: BTreeMap<DigestKey, u64>,
    /// The folders of `tool-results` named, as [`crate::offload_sources::segment_key`] compares them.
    pub results: BTreeMap<String, u64>,
    /// The media assets named.
    pub assets: BTreeMap<String, u64>,
}

impl LogRefs {
    /// Adds a later file of the same log.
    pub fn add(&mut self, other: Self) {
        fn first<K: Ord>(names: &mut BTreeMap<K, u64>, others: BTreeMap<K, u64>) {
            for (name, ordinal) in others {
                names.entry(name).and_modify(|at| *at = ordinal.min(*at)).or_insert(ordinal);
            }
        }
        self.base = self.base.take().or(other.base);
        self.deleted = other.deleted.or(self.deleted);
        self.slots.extend(other.slots);
        first(&mut self.digests, other.digests);
        first(&mut self.results, other.results);
        first(&mut self.assets, other.assets);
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
    // A frame begins with its ordinal; what has none counts as named from the start.
    let ordinal = line.get(..16).and_then(|digits| u64::from_str_radix(str::from_utf8(digits).ok()?, 16).ok()).unwrap_or(0);
    if kind == Some(b"session") {
        refs.base = refs.base.take().or_else(|| base_of(line));
    }
    if matches!(kind, Some(b"session" | b"meta")) {
        refs.deleted = deleted_by(line).or(refs.deleted);
    }
    for (at, byte) in line.iter().enumerate() {
        let (before, rest) = (&line[..at], &line[at + 1..]);
        match byte {
            b':' if before.ends_with(b"sha256") => {
                if let Some(key) = digest_at(rest) {
                    refs.digests.entry(key).or_insert(ordinal);
                    if own_slots && before.ends_with(b"\"blob\":{\"digest\":\"sha256") {
                        refs.slots.insert((key, bytes_of(&rest[64..])));
                    }
                }
            }
            b'f' if before.ends_with(b"attachmentRe") => {
                if let Some(key) = digest_at(value(rest)) {
                    refs.digests.entry(key).or_insert(ordinal);
                }
            }
            b'd' if before.ends_with(b"assetI") => {
                let id = text(value(rest), |b| b.is_ascii_hexdigit() || b == b'-');
                if id.len() == 36 {
                    refs.assets.entry(String::from_utf8_lossy(id).into_owned()).or_insert(ordinal);
                }
            }
            b's' | b'S' if before.len() >= 11 && before[before.len() - 11..].eq_ignore_ascii_case(b"tool-result") => {
                let separators = text(rest, |b| b == b'/' || b == b'\\');
                let rest = &rest[separators.len()..];
                let name = text(rest, |b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
                if !separators.is_empty() && !name.is_empty() && rest.get(name.len()).is_some_and(|b| matches!(b, b'/' | b'\\')) {
                    refs.results.entry(crate::offload_sources::segment_key(&String::from_utf8_lossy(name))).or_insert(ordinal);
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
    for (at, pair) in hex.as_chunks::<2>().0.iter().enumerate() {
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

fn base_of(line: &[u8]) -> Option<BaseRef> {
    let at = line.windows(18).position(|found| found == b"\"base\":{\"session\":")? + 18;
    let base = text(&line[at..], |b| b != b'}');
    let id = text(value(base), |b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    // Where it does not say how far, all of it.
    let number = |key: &[u8]| {
        let at = base.windows(key.len()).position(|found| found == key)? + key.len();
        str::from_utf8(text(&base[at..], |b| b.is_ascii_digit())).ok()?.parse().ok()
    };
    let (end, cut) = (number(b"\"end_ordinal_exclusive\":").unwrap_or(u64::MAX), number(b"\"cut\":").unwrap_or(u64::MAX));
    (!id.is_empty()).then(|| BaseRef { session: String::from_utf8_lossy(id).into_owned(), end, cut })
}

/// Whether the record says the session is deleted (`true`) or not any more.
fn deleted_by(line: &[u8]) -> Option<bool> {
    let mark = b"\"deleted\"";
    line.windows(mark.len()).position(|found| found == mark)?;
    let record: serde_json::Value = serde_json::from_slice(&line[line.iter().position(|b| *b == b'{')?..]).ok()?;
    let change = &record["change"]["inline"];
    let said = change["set"][crate::summary::DELETED].as_bool().or_else(|| record["header"]["inline"][crate::summary::DELETED].as_bool());
    said.or_else(|| change["unset"].as_array()?.iter().any(|key| key == crate::summary::DELETED).then_some(false))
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
                r#"{{"k":"session","v":2,"id":"b","log_id":"L","header":{{"blob":{{"digest":"sha256:{}","bytes":20000,"mediaType":"application/json"}}}},"base":{{"session":"sess_a","log_id":"L","end_ordinal_exclusive":7,"cut":3}}}}"#,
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
        assert_eq!(named.base, Some(BaseRef { session: "sess_a".into(), end: 7, cut: 3 }));
        assert_eq!(named.slots.into_iter().collect::<Vec<_>>(), [(key('a'), 20000)], "an item's body and a header value are not taken back");
        assert_eq!(named.digests.into_keys().collect::<Vec<_>>(), ['a', 'b', 'c', 'd'].map(key));
        assert_eq!(named.results.into_keys().collect::<Vec<_>>(), ["sess_a"]);
        assert_eq!(named.assets.into_keys().collect::<Vec<_>>(), [asset]);
    }

    #[test]
    fn a_log_tells_whether_its_session_is_deleted_as_the_last_record_has_it() {
        let set = r#"{"k":"meta","change":{"inline":{"set":{"deleted":true},"unset":[]}}}"#;
        let unset = r#"{"k":"meta","change":{"inline":{"set":{},"unset":["deleted"]}}}"#;
        let talk = r#"{"k":"item","body":{"inline":{"text":"\"deleted\":true"}}}"#;
        assert_eq!([refs(&[talk]).deleted, refs(&[set, talk]).deleted, refs(&[set, unset]).deleted], [None, Some(true), Some(false)]);
    }

    #[test]
    fn text_that_only_looks_like_a_reference_names_nothing() {
        let named = refs(&[r#"{"k":"item","body":{"inline":"sha256:abc, tool-results/ and tool-results/x, assetId: none, attachmentRef"}}"#]);
        assert_eq!(named, LogRefs::default());
        assert_eq!(hex_of(&key_of(&"0f".repeat(32)).unwrap()), "0f".repeat(32));
    }
}
