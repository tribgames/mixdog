//! Frame encoding and the forward scan of FORMAT.md §2–§3.6, for the migration journal and the staged session logs:
//! the store's own codec and reader (`mixdog_store::framing`), so the two cannot drift; this module only keeps the
//! shape the migration reads (byte offsets and payload ranges).

use std::ops::Range;

use mixdog_store::schema::frame::FRAME_OVERHEAD;
use mixdog_store::schema::frame::HEADER_LEN;
use mixdog_store::schema::frame::ScanEnd;

/// CRC-32C (the frame checksum), from the store.
pub fn crc32c(data: &[u8]) -> u32 {
    mixdog_store::framing::crc32c(data)
}

/// Appends one frame (`45 + payload.len()` bytes) to `out`.
pub fn encode_into(out: &mut Vec<u8>, ordinal: u64, payload: &[u8]) {
    mixdog_store::framing::encode_into(out, ordinal, payload);
}

pub fn encode(ordinal: u64, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + FRAME_OVERHEAD);
    encode_into(&mut out, ordinal, payload);
    out
}

/// One committed frame found by `scan`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Committed {
    pub ordinal: u64,
    /// Byte offset of the frame in the scanned buffer.
    pub offset: usize,
    pub payload: Range<usize>,
}

/// Forward scan from offset 0 with `start_ordinal` due there: the store's reader (`mixdog_store::framing::scan`, groups
/// included), its committed frames and how it ended.
pub fn scan(buf: &[u8], start_ordinal: u64) -> (Vec<Committed>, ScanEnd) {
    let scan = mixdog_store::framing::scan(buf, 0, 0, start_ordinal);
    let committed = scan
        .frames
        .iter()
        .map(|frame| Committed { ordinal: frame.ordinal, offset: frame.start, payload: frame.start + HEADER_LEN..frame.start + HEADER_LEN + frame.len })
        .collect();
    (committed, scan.end)
}
