//! Documents are written here as `.hwpx` parts; the `.hwp` of a test is the engine's own save of one.

mod distribution;
mod edit;
#[allow(dead_code, reason = "the fixture serves the tests of mixdog-office as well")]
mod fixture;
mod names;
mod order;
mod read;
mod refuse;

use std::io::Read;
use std::io::Write;

use flate2::Compression;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;

fn deflated(data: &[u8]) -> Vec<u8> {
    let mut encoder = DeflateEncoder::new(Vec::new(), Compression::best());
    encoder.write_all(data).unwrap();
    encoder.finish().unwrap()
}

fn inflated(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    DeflateDecoder::new(data).read_to_end(&mut out).unwrap();
    out
}
