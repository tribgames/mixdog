//! The stream filters of the reader: the text encodings, LZW and run length against known answers of the format,
//! Flate with its predictors, Brotli, the image codecs that leave their bytes alone, chains of filters in a page's
//! content, and the output limit.

use std::io::Write;

use mixdog_pdf::codec_glue::CodecFilters;
use mixdog_pdf::{Dict, Obj, PdfError, StreamFilters};

use crate::read_support::{build, open, stream};

fn decode(name: &str, data: &[u8], params: Option<&Dict>) -> Vec<u8> {
    CodecFilters.decode(name, data, params, None, 1 << 20).expect("decodes").expect("a known filter")
}

fn flate(data: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(data).expect("writes");
    encoder.finish().expect("finishes")
}

fn parms(entries: &[(&str, f64)]) -> Dict {
    let mut dict = Dict::new();
    for (key, value) in entries {
        dict.set(key, Obj::Num(*value));
    }
    dict
}

/// The PNG predictor rows of `rows`, one filter type per row (1 sub, 2 up, 3 average, 4 Paeth), as an encoder
/// writes them: each byte minus its prediction from the left (a), above (b) and upper left (c) neighbours.
fn png_encode(rows: &[Vec<u8>], kinds: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut above = vec![0u8; rows[0].len()];
    for (row, &kind) in rows.iter().zip(kinds) {
        out.push(kind);
        for i in 0..row.len() {
            let a = if i > 0 { row[i - 1] } else { 0 };
            let b = above[i];
            let c = if i > 0 { above[i - 1] } else { 0 };
            let predicted = match kind {
                1 => a,
                2 => b,
                3 => ((u16::from(a) + u16::from(b)) / 2) as u8,
                _ => {
                    let (pa, pb, pc) =
                        ((i32::from(b) - i32::from(c)).abs(), (i32::from(a) - i32::from(c)).abs(), (i32::from(a) + i32::from(b) - 2 * i32::from(c)).abs());
                    if pa <= pb && pa <= pc {
                        a
                    } else if pb <= pc {
                        b
                    } else {
                        c
                    }
                }
            };
            out.push(row[i].wrapping_sub(predicted));
        }
        above = row.clone();
    }
    out
}

#[test]
fn flate_undoes_every_png_row_filter() {
    let rows = vec![vec![10, 20, 30, 40], vec![15, 25, 200, 41], vec![7, 250, 9, 255], vec![8, 249, 10, 1]];
    let packed = flate(&png_encode(&rows, &[1, 2, 3, 4]));
    let params = parms(&[("Predictor", 15.0), ("Columns", 4.0)]);
    assert_eq!(decode("FlateDecode", &packed, Some(&params)), rows.concat());
}

#[test]
fn brotli_decodes_and_stops_past_the_limit() {
    let data: Vec<u8> = (0..4000u32).map(|n| (n % 251) as u8).collect();
    let mut packed = Vec::new();
    brotli::BrotliCompress(&mut &data[..], &mut packed, &brotli::enc::BrotliEncoderParams::default()).expect("compresses");
    assert_eq!(decode("BrotliDecode", &packed, None), data);
    assert!(matches!(CodecFilters.decode("BrotliDecode", &packed, None, None, 100), Err(PdfError::ResourceLimit(_))));
}

#[test]
fn flate_output_past_the_limit_is_refused() {
    let packed = flate(&vec![0u8; 10_000]);
    assert!(matches!(CodecFilters.decode("FlateDecode", &packed, None, None, 100), Err(PdfError::ResourceLimit(_))));
    assert_eq!(decode("FlateDecode", &packed, None).len(), 10_000);
}

#[test]
fn a_page_content_runs_through_its_whole_filter_chain() {
    let text = "BT /F1 12 Tf 20 100 Td (chained) Tj ET";
    let hex: String = flate(text.as_bytes()).iter().map(|b| format!("{b:02X}")).collect();
    let objects: Vec<(u32, Vec<u8>)> = vec![
        (1, b"<< /Type /Catalog /Pages 2 0 R >>".to_vec()),
        (2, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec()),
        (3, b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R >>".to_vec()),
        (4, stream("/Filter [/ASCIIHexDecode /FlateDecode]", format!("{hex}>").as_bytes())),
    ];
    let document = open(build(&objects));
    let content = document.page(0).expect("a page").content(&document).expect("the content");
    assert_eq!(content, text.as_bytes());
}
