//! SHA-256 of values serialized straight into it, for digests over a whole request: no copy of the value or of its JSON is
//! made, and the serializer's short writes reach the hash in blocks.

use serde::Serialize;
use sha2::{Digest, Sha256};

const HELD_BYTES: usize = 4096;

#[derive(Default)]
pub(crate) struct ShaFeed {
    hasher: Sha256,
    held: Vec<u8>,
}

impl ShaFeed {
    pub fn update(&mut self, bytes: impl AsRef<[u8]>) {
        let bytes = bytes.as_ref();
        if self.held.len() + bytes.len() > HELD_BYTES {
            self.flush_held();
        }
        if bytes.len() >= HELD_BYTES {
            self.hasher.update(bytes);
        } else {
            self.held.extend_from_slice(bytes);
        }
    }

    /// `value` as `serde_json` writes it.
    pub fn json<T: Serialize + ?Sized>(&mut self, value: &T) {
        serde_json::to_writer(self, value).expect("a JSON value serialises");
    }

    /// The digest of everything fed so far; more may follow.
    pub fn digest(&mut self) -> [u8; 32] {
        self.flush_held();
        self.hasher.clone().finalize().into()
    }

    /// The digest of everything fed so far; the next feed starts anew.
    pub fn finish(&mut self) -> [u8; 32] {
        self.flush_held();
        self.hasher.finalize_reset().into()
    }

    fn flush_held(&mut self) {
        self.hasher.update(&self.held);
        self.held.clear();
    }
}

impl std::io::Write for ShaFeed {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.update(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub(crate) fn hex(digest: &[u8]) -> String {
    use std::fmt::Write;
    digest.iter().fold(String::with_capacity(digest.len() * 2), |mut out, byte| {
        let _ = write!(out, "{byte:02x}");
        out
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_feed_hashes_what_it_was_fed_whatever_the_pieces() {
        let text = "a line of \"text\"\n".repeat(1000);
        let mut feed = ShaFeed::default();
        feed.json(&text);
        feed.update(b"tail");
        let mut whole = serde_json::to_vec(&text).unwrap();
        whole.extend_from_slice(b"tail");
        let want: [u8; 32] = Sha256::digest(&whole).into();
        assert_eq!(feed.digest(), want);
        assert_eq!(feed.finish(), want);
        feed.update(b"tail");
        assert_eq!(feed.digest(), <[u8; 32]>::from(Sha256::digest(b"tail")));
    }
}
