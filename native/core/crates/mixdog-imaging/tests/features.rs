//! What the image codec does for a caller: decode, detect, probe, re-encode and fit an image to the model's limits.

#![allow(unsafe_code, reason = "the counting allocator wraps the system allocator")]

use std::alloc::GlobalAlloc;
use std::alloc::Layout;
use std::alloc::System;
use std::cell::Cell;

use mixdog_imaging::avif::{decode_avif, encode_avif};
use mixdog_imaging::encode::{encode_in_format, encode_jpeg};
use mixdog_imaging::resize::fit_inside;
use mixdog_imaging::{Branch, DECODE_PIXEL_LIMIT, ErrorClass, Format, Raster, ResizeOptions, decode, decoded_dimensions, probe, resize_image_buffer};

/// A `width` x `height` opaque RGB raster; `colour(x, y)` gives each pixel.
fn rgb(width: u32, height: u32, colour: impl Fn(u32, u32) -> [u8; 3]) -> Raster {
    let mut data = Vec::new();
    for y in 0..height {
        for x in 0..width {
            data.extend_from_slice(&colour(x, y));
        }
    }
    Raster { width, height, has_alpha: false, data }
}

fn solid(width: u32, height: u32, colour: [u8; 3]) -> Raster {
    rgb(width, height, |_, _| colour)
}

fn png(raster: &Raster) -> Vec<u8> {
    encode_in_format(raster, Format::Png).expect("png encodes")
}

fn pixel(rgba: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
    let at = ((y * width + x) * 4) as usize;
    [rgba[at], rgba[at + 1], rgba[at + 2], rgba[at + 3]]
}

#[test]
fn every_format_is_recognised_by_its_first_bytes() {
    let picture = solid(8, 8, [10, 20, 30]);
    assert_eq!(Format::sniff(&png(&picture)), Some(Format::Png));
    assert_eq!(Format::sniff(&encode_jpeg(&picture, 80, 0)), Some(Format::Jpeg));
    assert_eq!(Format::sniff(&encode_in_format(&picture, Format::Webp).unwrap()), Some(Format::Webp));
    assert_eq!(Format::sniff(b"GIF89a...."), Some(Format::Gif));
    assert_eq!(Format::sniff(b"II*\0...."), Some(Format::Tiff));
    assert_eq!(Format::sniff(b"  <?xml version=\"1.0\"?><svg xmlns=\"http://www.w3.org/2000/svg\"/>"), Some(Format::Svg));
    assert_eq!(Format::sniff(b"<html><body>not an image</body></html>"), None);
    assert_eq!(Format::sniff(b"plain text"), None);
}

#[test]
fn a_png_round_trips_pixel_for_pixel() {
    let picture = rgb(5, 3, |x, y| [(x * 40) as u8, (y * 80) as u8, 7]);
    let decoded = decode(&png(&picture), DECODE_PIXEL_LIMIT).unwrap();
    assert_eq!((decoded.width, decoded.height, decoded.format), (5, 3, Format::Png));
    assert!(!decoded.raster.has_alpha);
    assert_eq!(decoded.raster.data, picture.data);
}

#[test]
fn a_png_with_alpha_keeps_straight_colour_and_alpha() {
    let mut data = Vec::new();
    for alpha in [0u8, 64, 128, 255] {
        data.extend_from_slice(&[200, 100, 50, alpha]);
    }
    let raster = Raster { width: 4, height: 1, has_alpha: true, data: data.clone() };
    let decoded = decode(&png(&raster), DECODE_PIXEL_LIMIT).unwrap();
    assert!(decoded.raster.has_alpha);
    let back = decoded.raster.to_rgba();
    // Fully transparent pixels carry no colour; the others keep it exactly.
    assert_eq!(back[3], 0);
    assert_eq!(&back[4..], &data[4..]);
}

#[test]
fn a_jpeg_decodes_near_its_flat_colour_and_webp_lossless_is_exact_in_size() {
    let picture = solid(16, 16, [200, 40, 40]);
    let jpeg = decode(&encode_jpeg(&picture, 90, 0), DECODE_PIXEL_LIMIT).unwrap();
    assert_eq!((jpeg.width, jpeg.height, jpeg.format), (16, 16, Format::Jpeg));
    for (got, want) in jpeg.raster.to_rgba()[..3].iter().zip([200u8, 40, 40]) {
        assert!(got.abs_diff(want) <= 4, "{got} vs {want}");
    }
    let webp = decode(&encode_in_format(&picture, Format::Webp).unwrap(), DECODE_PIXEL_LIMIT).unwrap();
    assert_eq!((webp.width, webp.height, webp.format), (16, 16, Format::Webp));
}

#[test]
fn probe_and_decoded_dimensions_report_the_stored_size() {
    let bytes = png(&solid(37, 11, [1, 2, 3]));
    assert_eq!(probe(&bytes).unwrap(), (37, 11));
    assert_eq!(decoded_dimensions(&bytes).unwrap(), (37, 11));
}

#[test]
fn bytes_that_are_not_an_image_are_refused_as_invalid() {
    let error = decode(b"this is not an image at all", DECODE_PIXEL_LIMIT).unwrap_err();
    assert_eq!(error.class(), ErrorClass::Invalid);
    let truncated = png(&solid(20, 20, [9, 9, 9]));
    let error = decode(&truncated[..truncated.len() / 2], DECODE_PIXEL_LIMIT).unwrap_err();
    assert_eq!(error.class(), ErrorClass::Invalid);
}

#[test]
fn an_image_over_the_pixel_limit_is_refused_before_its_pixels_are_read() {
    let bytes = png(&solid(40, 30, [5, 5, 5]));
    // 1200 pixels against a limit of 1000.
    assert!(decode(&bytes, 1000).is_err());
    assert!(decode(&bytes, 1200).is_ok());
}

/// `jpeg` with an EXIF APP1 segment (big endian) that holds the orientation tag, after its start of image.
fn oriented(jpeg: &[u8], orientation: u8) -> Vec<u8> {
    let mut exif = b"Exif\0\0MM\0*\0\0\0\x08".to_vec();
    exif.extend_from_slice(&[0, 1, 0x01, 0x12, 0, 3, 0, 0, 0, 1, 0, orientation, 0, 0, 0, 0, 0, 0]);
    let length = (exif.len() + 2) as u16;
    let mut out = jpeg[..2].to_vec();
    out.extend_from_slice(&[0xFF, 0xE1]);
    out.extend_from_slice(&length.to_be_bytes());
    out.extend_from_slice(&exif);
    out.extend_from_slice(&jpeg[2..]);
    out
}

/// A JPEG of `raster` whose EXIF says `orientation`.
fn jpeg_with_orientation(raster: &Raster, orientation: u8) -> Vec<u8> {
    oriented(&encode_jpeg(raster, 85, 0), orientation)
}

#[test]
fn the_exif_orientation_is_reported_and_the_stored_size_is_not_rotated() {
    let bytes = jpeg_with_orientation(&solid(24, 8, [90, 90, 200]), 6);
    let decoded = decode(&bytes, DECODE_PIXEL_LIMIT).unwrap();
    assert_eq!(decoded.orientation, 6);
    assert_eq!((decoded.width, decoded.height), (24, 8));
    assert_eq!(decode(&encode_jpeg(&solid(24, 8, [0; 3]), 85, 0), DECODE_PIXEL_LIMIT).unwrap().orientation, 1);
}

#[test]
fn a_portrait_photo_re_encoded_for_the_model_stands_upright() {
    // Stored on its side: the left half red, the right half blue. Orientation 6 turns the red to the top.
    let sideways = |width: u32, height: u32| jpeg_with_orientation(&rgb(width, height, |x, _| if x < width / 2 { [220, 20, 20] } else { [20, 20, 220] }), 6);
    let photo = sideways(2400, 1200);
    let resized = resize_image_buffer(&photo, "jpg", ResizeOptions::default()).unwrap().unwrap();
    assert_eq!((resized.dimensions.original_width, resized.dimensions.original_height), (1200, 2400));
    let budgeted = resize_image_buffer(&photo, "jpg", ResizeOptions { max_tokens: 1, ..ResizeOptions::default() }).unwrap().unwrap();
    let fitted = mixdog_imaging::fit_tool_image_jpeg(&photo, |_| true).unwrap();
    assert_eq!(probe(&photo).unwrap(), (1200, 2400));
    let compacted = mixdog_imaging::encode_tool_image_jpeg(&photo, 600, 1200, false, 85).unwrap();
    assert_eq!((compacted.width, compacted.height), (600, 1200));
    let (_, attached) = import(&photo).expect("imported").rendition.expect("a rendition");
    for (route, bytes) in [("resize", resized.data), ("budget", budgeted.data), ("tool", fitted.data), ("compact", compacted.data), ("attachment", attached)] {
        let shown = decode(&bytes, DECODE_PIXEL_LIMIT).unwrap();
        assert!(shown.height > shown.width && shown.orientation == 1, "{route}: {}x{}", shown.width, shown.height);
        let rgba = shown.raster.to_rgba();
        let (top, bottom) = (pixel(&rgba, shown.width, shown.width / 2, 10), pixel(&rgba, shown.width, shown.width / 2, shown.height - 10));
        assert!(top[0] > 150 && bottom[2] > 150, "{route}: {top:?} over {bottom:?}");
    }
    let small = sideways(400, 300);
    let kept = resize_image_buffer(&small, "jpg", ResizeOptions::default()).unwrap().unwrap();
    assert_eq!((kept.branch, kept.data == small), (Branch::Original, true));
    assert!(import(&small).expect("imported").rendition.is_none());
}

#[test]
fn svg_text_is_rasterised_at_its_declared_size_with_exact_fill_colour() {
    let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="30" height="20"><rect width="30" height="20" fill="#336699"/></svg>"##;
    let decoded = decode(svg, DECODE_PIXEL_LIMIT).unwrap();
    assert_eq!((decoded.width, decoded.height, decoded.format), (30, 20, Format::Svg));
    assert_eq!(pixel(&decoded.raster.to_rgba(), 30, 15, 10), [0x33, 0x66, 0x99, 255]);
    let resized = resize_image_buffer(svg, "svg", ResizeOptions::default()).unwrap().unwrap();
    assert_eq!(resized.mime, "image/png");
    // A picture with a short side under 200 is enlarged to 200, keeping its 3:2 aspect.
    assert_eq!((resized.dimensions.original_width, resized.dimensions.original_height), (30, 20));
    assert_eq!((resized.dimensions.display_width, resized.dimensions.display_height), (300, 200));
}

#[test]
fn an_svg_that_needs_no_resizing_is_still_handed_on_as_a_png() {
    let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="400" height="300"><rect width="400" height="300" fill="#336699"/></svg>"##;
    let resized = resize_image_buffer(svg, "svg", ResizeOptions::default()).unwrap().unwrap();
    assert_eq!(resized.mime, "image/png");
    let back = decode(&resized.data, DECODE_PIXEL_LIMIT).unwrap();
    assert_eq!((back.width, back.height, back.format), (400, 300, Format::Png));
    assert_eq!(pixel(&back.raster.to_rgba(), 400, 200, 150), [0x33, 0x66, 0x99, 255]);
}

#[test]
fn malformed_svg_is_refused_as_invalid() {
    let error = decode(b"<svg xmlns=\"http://www.w3.org/2000/svg\"><rect", DECODE_PIXEL_LIMIT).unwrap_err();
    assert_eq!(error.class(), ErrorClass::Invalid);
}

#[test]
fn an_image_that_already_fits_is_returned_unchanged() {
    let bytes = png(&solid(600, 300, [1, 2, 3]));
    let resized = resize_image_buffer(&bytes, "png", ResizeOptions::default()).unwrap().unwrap();
    assert_eq!(resized.branch, Branch::Original);
    assert_eq!(resized.data, bytes);
    assert_eq!((resized.dimensions.original_width, resized.dimensions.display_width), (600, 600));
}

#[test]
fn a_wide_image_is_fitted_inside_the_provider_box_keeping_its_aspect() {
    let bytes = png(&solid(3000, 1000, [40, 80, 120]));
    let resized = resize_image_buffer(&bytes, "png", ResizeOptions::default()).unwrap().unwrap();
    let dims = resized.dimensions;
    assert_eq!((dims.original_width, dims.original_height), (3000, 1000));
    // The provider box is 1568 wide and counted in whole patches, so the width lands on or just under it.
    assert!((1500..=1568).contains(&dims.display_width), "{}", dims.display_width);
    let ratio = f64::from(dims.display_width) / f64::from(dims.display_height);
    assert!((ratio - 3.0).abs() < 0.03, "aspect {ratio}");
    let back = decode(&resized.data, DECODE_PIXEL_LIMIT).unwrap();
    assert_eq!((back.width, back.height), (dims.display_width, dims.display_height));
    // A flat picture stays flat through resampling.
    assert_eq!(&back.raster.to_rgba()[..4], &[40, 80, 120, 255]);
}

#[test]
fn a_token_budget_too_small_for_the_picture_falls_back_to_a_smaller_jpeg() {
    let noisy = rgb(300, 300, |x, y| [(x * 7 + y * 13) as u8, (x * y) as u8, (x ^ y) as u8]);
    let bytes = png(&noisy);
    let options = ResizeOptions { max_tokens: 50, ..ResizeOptions::default() };
    let resized = resize_image_buffer(&bytes, "png", options).unwrap().unwrap();
    assert!(matches!(resized.branch, Branch::TokenJpeg | Branch::TokenFallback));
    assert_eq!(resized.mime, "image/jpeg");
    assert!(resized.data.len() < bytes.len());
}

#[test]
fn fitting_inside_a_box_keeps_the_aspect_and_never_enlarges_when_asked() {
    let picture = solid(200, 100, [10, 10, 10]);
    let smaller = fit_inside(&picture, 50, 50, true);
    assert_eq!((smaller.width, smaller.height), (50, 25));
    let kept = fit_inside(&picture, 400, 400, true);
    assert_eq!((kept.width, kept.height), (200, 100));
}

#[test]
fn an_avif_written_from_a_picture_reads_back_at_the_same_size_and_near_colour() {
    let picture = solid(32, 16, [220, 30, 30]);
    let bytes = encode_avif(&picture).expect("avif encodes");
    assert_eq!(Format::sniff(&bytes), Some(Format::Avif));
    assert_eq!(&bytes[4..12], b"ftypavif");
    let back = decode_avif(&bytes, DECODE_PIXEL_LIMIT).unwrap();
    assert_eq!((back.width, back.height), (32, 16));
    let rgba = back.raster.to_rgba();
    for (got, want) in rgba[..3].iter().zip([220u8, 30, 30]) {
        assert!(got.abs_diff(want) <= 12, "{got} vs {want}");
    }
}

#[test]
fn a_damaged_avif_is_an_invalid_image_not_a_panic() {
    let mut bytes = encode_avif(&solid(16, 16, [1, 2, 3])).unwrap();
    for cut in [bytes.len() / 2, 20] {
        let error = decode(&bytes[..cut], DECODE_PIXEL_LIMIT).unwrap_err();
        assert_eq!(error.class(), ErrorClass::Invalid);
    }
    let last = bytes.len() - 1;
    bytes[last / 2..last].fill(0xFF);
    // Damaged payload: either decodes to something of the stored size or fails as invalid.
    match decode(&bytes, DECODE_PIXEL_LIMIT) {
        Ok(decoded) => assert_eq!((decoded.width, decoded.height), (16, 16)),
        Err(error) => assert_eq!(error.class(), ErrorClass::Invalid),
    }
}

mod container {
    use std::sync::OnceLock;

    use super::*;

    fn be32(data: &[u8], at: usize) -> usize {
        u32::from_be_bytes(data[at..at + 4].try_into().unwrap()) as usize
    }

    /// `(kind, start, end)` of the boxes laid one after another in `data`.
    fn children(data: &[u8]) -> Vec<([u8; 4], usize, usize)> {
        let mut found = Vec::new();
        let mut at = 0;
        while at + 8 <= data.len() {
            let size = be32(data, at);
            assert!(size >= 8 && at + size <= data.len(), "box at {at} has size {size}");
            found.push((data[at + 4..at + 8].try_into().unwrap(), at, at + size));
            at += size;
        }
        found
    }

    fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        [&((body.len() + 8) as u32).to_be_bytes()[..], kind, body].concat()
    }

    fn add(data: &mut [u8], at: usize, width: usize, delta: usize) {
        let value = match width {
            4 => be32(data, at) + delta,
            8 => u64::from_be_bytes(data[at..at + 8].try_into().unwrap()) as usize + delta,
            other => panic!("offset size {other}"),
        };
        data[at..at + width].copy_from_slice(&value.to_be_bytes()[8 - width..]);
    }

    /// `iloc` with every absolute offset moved by `delta`.
    fn shift_iloc(iloc: &mut [u8], delta: usize) {
        let body = 8;
        let version = iloc[body];
        let (offset_size, length_size) = ((iloc[body + 4] >> 4) as usize, (iloc[body + 4] & 15) as usize);
        let (base_size, index_size) = ((iloc[body + 5] >> 4) as usize, (iloc[body + 5] & 15) as usize);
        let (count, mut at) =
            if version < 2 { (u16::from_be_bytes([iloc[body + 6], iloc[body + 7]]) as usize, body + 8) } else { (be32(iloc, body + 6), body + 10) };
        for _ in 0..count {
            at += if version < 2 { 2 } else { 4 };
            if version >= 1 {
                at += 2;
            }
            at += 2;
            if base_size > 0 {
                add(iloc, at, base_size, delta);
                at += base_size;
            }
            let extents = u16::from_be_bytes([iloc[at], iloc[at + 1]]) as usize;
            at += 2;
            for _ in 0..extents {
                if version >= 1 {
                    at += index_size;
                }
                if base_size == 0 {
                    add(iloc, at, offset_size, delta);
                }
                at += offset_size + length_size;
            }
        }
    }

    /// `avif` with the property boxes `props` associated with its primary item.
    pub fn with_properties(avif: &[u8], props: &[Vec<u8>]) -> Vec<u8> {
        with_associated(avif, props, &(0..props.len()).collect::<Vec<_>>())
    }

    /// `avif` with the property boxes `props`, of which the primary item is associated with those `associations` name (by their
    /// place in `props`, as many times as each is named).
    pub fn with_associated(avif: &[u8], props: &[Vec<u8>], associations: &[usize]) -> Vec<u8> {
        let (_, meta_start, meta_end) = *children(avif).iter().find(|c| &c.0 == b"meta").expect("meta");
        let meta_children = children(&avif[meta_start + 12..meta_end]);
        let inner = &avif[meta_start + 12..meta_end];
        let part = |kind: &[u8; 4]| *meta_children.iter().find(|c| &c.0 == kind).unwrap_or_else(|| panic!("no {}", String::from_utf8_lossy(kind)));
        let (_, p0, p1) = part(b"pitm");
        let pitm = &inner[p0 + 8..p1];
        let primary = if pitm[0] == 0 { u16::from_be_bytes([pitm[4], pitm[5]]) as u32 } else { be32(pitm, 4) as u32 };
        let (_, i0, i1) = part(b"iprp");
        let iprp = &inner[i0 + 8..i1];
        let prp_children = children(iprp);
        let find = |kind: &[u8; 4]| *prp_children.iter().find(|c| &c.0 == kind).unwrap_or_else(|| panic!("no {}", String::from_utf8_lossy(kind)));
        let (_, c0, c1) = find(b"ipco");
        let existing = children(&iprp[c0 + 8..c1]).len();
        let new_ipco = boxed(b"ipco", &[&iprp[c0 + 8..c1], &props.concat()[..]].concat());
        // ipma: the entries re-written with the new indices after the primary item's own.
        let (_, a0, a1) = find(b"ipma");
        let ipma = &iprp[a0 + 8..a1];
        let (version, wide) = (ipma[0], ipma[3] & 1 == 1);
        let mut rebuilt = ipma[..8].to_vec();
        let mut at = 8;
        for _ in 0..be32(ipma, 4) {
            let (id, id_len) = if version < 1 { (u16::from_be_bytes([ipma[at], ipma[at + 1]]) as u32, 2) } else { (be32(ipma, at) as u32, 4) };
            let count = ipma[at + id_len] as usize;
            let width = if wide { 2 } else { 1 };
            let list = &ipma[at + id_len + 1..at + id_len + 1 + count * width];
            rebuilt.extend_from_slice(&ipma[at..at + id_len]);
            if id == primary {
                rebuilt.push((count + associations.len()) as u8);
                rebuilt.extend_from_slice(list);
                for &n in associations {
                    let index = (existing + 1 + n) as u16;
                    rebuilt.extend_from_slice(&if wide { index.to_be_bytes().to_vec() } else { vec![index as u8] });
                }
            } else {
                rebuilt.push(count as u8);
                rebuilt.extend_from_slice(list);
            }
            at += id_len + 1 + count * width;
        }
        let new_ipma = boxed(b"ipma", &rebuilt);
        let mut new_iprp_body = Vec::new();
        for (kind, start, end) in &prp_children {
            match kind {
                b"ipco" => new_ipco.iter().for_each(|b| new_iprp_body.push(*b)),
                b"ipma" => new_ipma.iter().for_each(|b| new_iprp_body.push(*b)),
                _ => new_iprp_body.extend_from_slice(&iprp[*start..*end]),
            }
        }
        let new_iprp = boxed(b"iprp", &new_iprp_body);
        let delta = new_iprp.len() - (i1 - i0);
        let mut new_meta_body = avif[meta_start + 8..meta_start + 12].to_vec();
        for (kind, start, end) in &meta_children {
            let mut piece = inner[*start..*end].to_vec();
            match kind {
                b"iprp" => piece = new_iprp.clone(),
                b"iloc" => shift_iloc(&mut piece, delta),
                _ => {}
            }
            new_meta_body.extend_from_slice(&piece);
        }
        [&avif[..meta_start], &boxed(b"meta", &new_meta_body)[..], &avif[meta_end..]].concat()
    }

    /// 16 x 8, colourful in both directions so a wrong transformation moves every pixel.
    fn source() -> &'static (Vec<u8>, Raster) {
        static SOURCE: OnceLock<(Vec<u8>, Raster)> = OnceLock::new();
        SOURCE.get_or_init(|| {
            let bytes = encode_avif(&rgb(16, 8, |x, y| [(x * 16) as u8, (y * 32) as u8, 255 - (x * 16) as u8])).expect("avif encodes");
            let base = decode_avif(&bytes, DECODE_PIXEL_LIMIT).expect("decodes").raster;
            (bytes, base)
        })
    }

    fn decoded(props: &[Vec<u8>]) -> Raster {
        let patched = with_properties(&source().0, props);
        decode_avif(&patched, DECODE_PIXEL_LIMIT).expect("the patched file decodes").raster
    }

    fn rgb_at(raster: &Raster, x: u32, y: u32) -> [u8; 3] {
        let at = ((y * raster.width + x) * 3) as usize;
        raster.data[at..at + 3].try_into().unwrap()
    }

    /// `raster` of `out_width` x `out_height` equals the base picture read through `place`.
    fn assert_is(raster: &Raster, out_width: u32, out_height: u32, place: impl Fn(u32, u32) -> (u32, u32)) {
        let base = &source().1;
        assert_eq!((raster.width, raster.height), (out_width, out_height));
        for y in 0..out_height {
            for x in 0..out_width {
                let (sx, sy) = place(x, y);
                assert_eq!(rgb_at(raster, x, y), rgb_at(base, sx, sy), "pixel {x},{y}");
            }
        }
    }

    #[test]
    fn a_patched_file_with_no_properties_decodes_as_the_original() {
        assert_is(&decoded(&[]), 16, 8, |x, y| (x, y));
    }

    #[test]
    fn irot_turns_the_picture_counter_clockwise_by_quarter_turns() {
        // One turn takes the right edge to the top: output (x, y) is the source at (w - 1 - y, x).
        assert_is(&decoded(&[boxed(b"irot", &[1])]), 8, 16, |x, y| (15 - y, x));
        assert_is(&decoded(&[boxed(b"irot", &[2])]), 16, 8, |x, y| (15 - x, 7 - y));
        assert_is(&decoded(&[boxed(b"irot", &[3])]), 8, 16, |x, y| (y, 7 - x));
        // The angle is the low two bits: 4 is no turn.
        assert_is(&decoded(&[boxed(b"irot", &[4])]), 16, 8, |x, y| (x, y));
    }

    #[test]
    fn imir_mirrors_the_picture_on_the_axis_it_names() {
        assert_is(&decoded(&[boxed(b"imir", &[0])]), 16, 8, |x, y| (x, 7 - y));
        assert_is(&decoded(&[boxed(b"imir", &[1])]), 16, 8, |x, y| (15 - x, y));
    }

    fn clap(values: [i32; 8]) -> Vec<u8> {
        boxed(b"clap", &values.iter().flat_map(|v| v.to_be_bytes()).collect::<Vec<u8>>())
    }

    #[test]
    fn clap_keeps_the_aperture_centred_or_moved_by_its_offset() {
        // 8 x 4 about the centre of 16 x 8: columns 4..12, rows 2..6.
        assert_is(&decoded(&[clap([8, 1, 4, 1, 0, 1, 0, 1])]), 8, 4, |x, y| (x + 4, y + 2));
        // The centre moved by (+2, -1): columns 6..14, rows 1..5.
        assert_is(&decoded(&[clap([8, 1, 4, 1, 2, 1, -1, 1])]), 8, 4, |x, y| (x + 6, y + 1));
    }

    #[test]
    fn transformations_apply_in_the_order_the_container_lists_them() {
        // Crop, then turn: 8 x 4 becomes 4 x 8.
        let crop_then_turn = decoded(&[clap([8, 1, 4, 1, 0, 1, 0, 1]), boxed(b"irot", &[1])]);
        assert_is(&crop_then_turn, 4, 8, |x, y| ((7 - y) + 4, x + 2));
        // Turn, then crop an 8 x 4 window out of the 8 x 16 result.
        let turn_then_crop = decoded(&[boxed(b"irot", &[1]), clap([8, 1, 4, 1, 0, 1, 0, 1])]);
        assert_is(&turn_then_crop, 8, 4, |x, y| (15 - (y + 6), x));
    }

    fn nclx(matrix: u8, full_range: bool) -> Vec<u8> {
        boxed(b"colr", &[b"nclx".as_slice(), &[0, 1, 0, 13, 0, matrix, if full_range { 0x80 } else { 0 }]].concat())
    }

    fn mean_difference(a: &Raster, b: &Raster) -> f64 {
        a.data.iter().zip(&b.data).map(|(p, q)| f64::from(p.abs_diff(*q))).sum::<f64>() / a.data.len() as f64
    }

    #[test]
    fn an_nclx_box_chooses_the_matrix_and_range_the_pixels_are_converted_with() {
        let base = &source().1;
        // The encoder writes BT.601 full range: naming exactly that changes nothing.
        assert_eq!(mean_difference(&decoded(&[nclx(6, true)]), base), 0.0);
        // Another matrix or a limited range reads the same samples as different colours.
        assert!(mean_difference(&decoded(&[nclx(1, true)]), base) > 1.0);
        assert!(mean_difference(&decoded(&[nclx(6, false)]), base) > 1.0);
    }

    #[test]
    fn an_icc_profile_takes_the_pixels_to_srgb() {
        let grey = encode_avif(&solid(16, 8, [128, 128, 128])).unwrap();
        let plain = decode_avif(&grey, DECODE_PIXEL_LIMIT).unwrap().raster;
        let profile = boxed(b"colr", &[b"prof".as_slice(), &linear_srgb_profile()].concat());
        let tagged = decode_avif(&with_properties(&grey, &[profile]), DECODE_PIXEL_LIMIT).unwrap().raster;
        // Light-linear 128/255 is 188 on the sRGB curve (1.055 * 0.502^(1/2.4) - 0.055 = 0.737).
        for (before, after) in plain.data.chunks_exact(3).zip(tagged.data.chunks_exact(3)) {
            assert!(before.iter().all(|v| v.abs_diff(128) <= 6), "{before:?}");
            assert!(after.iter().all(|v| v.abs_diff(188) <= 8), "{after:?}");
        }
    }

    #[test]
    fn a_profile_associated_many_times_is_read_where_it_lies() {
        // One property of a 2 MiB profile (most of it a private tag), associated 200 times: copied out at every association it was
        // 400 MiB before anything was charged.
        let mut tags = linear_srgb_tags();
        tags.push((b"zzzz", vec![7; 2 << 20]));
        let profile = boxed(b"colr", &[b"prof".as_slice(), &icc_profile(b"RGB ", &tags)].concat());
        let bytes = with_associated(&encode_avif(&solid(16, 8, [128, 128, 128])).unwrap(), &[profile], &[0; 200]);
        let budget = WORKER_BYTES - bytes.len() as u64;
        let (verdict, grown) = peak_during(|| import(&bytes));
        assert_eq!(verdict.map(|verdict| (verdict.width, verdict.height)).ok(), Some((16, 8)));
        assert!(grown < 32 << 20 && grown as u64 <= budget, "import: {grown} bytes held");
    }

    #[test]
    fn an_avif_profile_is_converted_only_where_the_conversion_fits_beside_the_picture() {
        let grey = encode_avif(&solid(16, 8, [128, 128, 128])).unwrap();
        let bytes = with_properties(&grey, &[boxed(b"colr", &[b"prof".as_slice(), &linear_srgb_profile()].concat())]);
        // Light-linear 128/255 is 188 on the sRGB curve.
        for (budget, expected) in [(mixdog_imaging::CONVERSION_BYTES, 128), (mixdog_imaging::CONVERSION_BYTES + (1 << 20), 188)] {
            let (decoded, grown) = peak_during(|| mixdog_imaging::decode::decode_within(&bytes, DECODE_PIXEL_LIMIT, budget));
            let decoded = decoded.unwrap_or_else(|error| panic!("{budget}: {}", error.sentence()));
            assert!(decoded.raster.data.iter().all(|v| v.abs_diff(expected) <= 8), "{budget}: {:?}", &decoded.raster.data[..3]);
            assert!(grown as u64 <= budget, "{grown} bytes held for {budget}");
        }
    }

    /// The size of a [`photo`]: twelve tiles of 128x128, the smallest the encoder makes above quality 80 (256x256 below it).
    const PHOTO: (usize, usize) = (512, 384);

    /// An AVIF of a photograph-like picture (4:4:4, as the encoder writes), at 10 bits when `ten`, with an alpha plane when `alpha`,
    /// in as many tiles as `threads` allow: with more than one, at a quality whose tiles are small.
    fn photo(ten: bool, alpha: bool, threads: usize) -> Vec<u8> {
        let (width, height) = PHOTO;
        let encoder = ravif::Encoder::new()
            .with_quality(if threads > 1 { 90.0 } else { 70.0 })
            .with_alpha_quality(70.0)
            .with_speed(10)
            .with_bit_depth(if ten { ravif::BitDepth::Ten } else { ravif::BitDepth::Eight })
            .with_num_threads(Some(threads));
        let channel = |i: usize, k: usize| ((i % width * (3 + k) + i / width * (5 - k)) % 251) as u8;
        if alpha {
            let pixels: Vec<ravif::RGBA8> =
                (0..width * height).map(|i| ravif::RGBA8::new(channel(i, 0), channel(i, 1), channel(i, 2), (i % 199) as u8 + 40)).collect();
            encoder.encode_rgba(ravif::Img::new(&pixels[..], width, height)).unwrap().avif_file
        } else {
            let pixels: Vec<ravif::RGB8> = (0..width * height).map(|i| ravif::RGB8::new(channel(i, 0), channel(i, 1), channel(i, 2))).collect();
            encoder.encode_rgb(ravif::Img::new(&pixels[..], width, height)).unwrap().avif_file
        }
    }

    /// How many tiles a [`photo`] is coded in, as its frame header says: the reduced header of a still, with superblocks of 64x64
    /// and no super-resolution, as the encoder writes it (AV1 specification, 5.9.2 and 5.9.15).
    fn tiles_of(photo: &[u8]) -> usize {
        const OBU_FRAME: u8 = 6;
        let parsed = avif_parse::read_avif(&mut std::io::Cursor::new(photo)).unwrap();
        let mut rest: &[u8] = &parsed.primary_item;
        let frame = loop {
            let kind = rest[0] >> 3 & 15;
            let length = 1 + rest[1..].iter().position(|byte| byte & 0x80 == 0).unwrap();
            let size = rest[1..=length].iter().rev().fold(0, |size, byte| size << 7 | usize::from(byte & 0x7F));
            let payload = &rest[1 + length..][..size];
            if kind == OBU_FRAME {
                break payload;
            }
            rest = &rest[1 + length + size..];
        };
        let mut bits = frame.iter().flat_map(|byte| (0..8).rev().map(move |bit| byte >> bit & 1 == 1));
        let mut bit = || bits.next().unwrap();
        let _disable_cdf_update = bit();
        let screen_content = bit();
        if screen_content {
            let _force_integer_mv = bit();
        }
        assert!(!bit(), "the photo is shown at another size than it is coded in");
        if screen_content {
            let _allow_intrabc = bit();
        }
        assert!(bit(), "the photo's tiles are not spaced uniformly");
        let mut along = |side: usize| {
            let blocks = side.div_ceil(64);
            let mut parts = 1;
            while parts < blocks && bit() {
                parts *= 2;
            }
            blocks.div_ceil(blocks.div_ceil(parts))
        };
        along(PHOTO.0) * along(PHOTO.1)
    }

    #[test]
    fn ordinary_avif_photos_import_and_decode_within_what_they_are_charged() {
        let (eight, tiled) = (photo(false, false, 1), photo(false, false, 8));
        assert_eq!((tiles_of(&eight), tiles_of(&tiled)), (1, 8));
        let profile = boxed(b"colr", &[b"prof".as_slice(), &linear_srgb_profile()].concat());
        let photos = [
            ("8-bit", eight.clone()),
            ("10-bit", photo(true, false, 1)),
            ("8-bit with alpha", photo(false, true, 1)),
            ("10-bit with alpha", photo(true, true, 1)),
            ("8-bit in eight tiles", tiled),
            ("with an ICC profile", with_properties(&eight, &[profile])),
            ("with nclx", with_properties(&eight, &[nclx(1, false)])),
            ("turned a quarter", with_properties(&eight, &[boxed(b"irot", &[1])])),
        ];
        for (name, bytes) in photos {
            let verdict = import(&bytes).unwrap_or_else(|reject| panic!("{name}: {reject:?}"));
            assert!(verdict.width * verdict.height == (PHOTO.0 * PHOTO.1) as u32, "{name}");
            let decoded = mixdog_imaging::decode::decode_within(&bytes, DECODE_PIXEL_LIMIT, charge_of(&bytes));
            decoded.unwrap_or_else(|error| panic!("{name}: {}", error.sentence()));
        }
    }

    /// `value`'s low `count` bits, most significant first.
    fn put(bits: &mut Vec<bool>, value: u32, count: u32) {
        (0..count).rev().for_each(|bit| bits.push(value >> bit & 1 == 1));
    }

    /// The sequence header OBU whose syntax elements are `bits`, with its trailing bits and its size.
    fn sequence_obu(mut bits: Vec<bool>) -> Vec<u8> {
        bits.push(true);
        while bits.len() % 8 != 0 {
            bits.push(false);
        }
        let payload: Vec<u8> = bits.chunks(8).map(|byte| byte.iter().fold(0, |value, &bit| value << 1 | u8::from(bit))).collect();
        [&[1 << 3 | 2, payload.len() as u8][..], &payload].concat()
    }

    /// A sequence header OBU of a still (the reduced header) of `width` x `height` 4:4:4 samples of `depth` bits (10 or 12), with
    /// super-resolution and film grain enabled as asked.
    fn sequence_header(width: u32, height: u32, depth: u8, superres: bool, grain: bool) -> Vec<u8> {
        let mut bits = Vec::new();
        // Profile 1 is 4:4:4 at 8 or 10 bits; profile 2 has 12-bit 4:4:4.
        let profile = if depth == 12 { 2 } else { 1 };
        // A still with the reduced header, at level 31 (no level's limits), its frame's size in 16 bits each.
        for (value, count) in [(profile, 3), (1, 1), (1, 1), (31, 5), (15, 4), (15, 4), (width - 1, 16), (height - 1, 16)] {
            put(&mut bits, value, count);
        }
        // 64x64 superblocks, filter-intra and intra-edge filtering, super-resolution, CDEF and loop restoration.
        for value in [0, 1, 1, u32::from(superres), 1, 1] {
            put(&mut bits, value, 1);
        }
        // High bit depth (and, for profile 2, twelve bits and not monochrome), no colour description, full range, 4:4:4 (profile 2
        // says so), one chroma quantizer, film grain.
        let colour: &[u32] = if profile == 2 { &[1, 1, 0, 0, 1, 0, 0] } else { &[1, 0, 1, 0] };
        for &value in colour.iter().chain(&[u32::from(grain)]) {
            put(&mut bits, value, 1);
        }
        sequence_obu(bits)
    }

    /// The full sequence header OBU of a `width` x `height` monochrome 8-bit still that carries timing information.
    fn timed_monochrome_header(width: u32, height: u32) -> Vec<u8> {
        let mut bits = Vec::new();
        // Profile 0, a still without the reduced header; timing information (a tick of 1 in a time scale of 1, no fixed interval),
        // no decoder model, no display delays; one operating point at level 31 (main tier); the frame's size in 16 bits each, no
        // frame ids.
        let fields = [(0, 3), (1, 1), (0, 1), (1, 1), (1, 32), (1, 32), (0, 1), (0, 1), (0, 1), (0, 5), (0, 12), (31, 5), (0, 1)];
        let size = [(15, 4), (15, 4), (width - 1, 16), (height - 1, 16), (0, 1)];
        // 64x64 superblocks, filter-intra and intra-edge filtering; no inter-intra, masked compound, warped motion, dual filter or
        // order hints; screen content tools and integer motion vectors chosen per frame; no super-resolution; CDEF and loop
        // restoration; 8 bits, monochrome, no colour description, full range; no film grain.
        let tools = [0, 1, 1, 0, 0, 0, 0, 0, 1, 1, 0, 1, 1, 0, 1, 0, 1, 0].map(|value| (value, 1));
        for (value, count) in fields.into_iter().chain(size).chain(tools) {
            put(&mut bits, value, count);
        }
        sequence_obu(bits)
    }

    /// An AVIF of `items` laid one after another in one `mdat`, the first its primary item and, when `alpha`, the second its alpha
    /// plane (an `auxl` reference to the primary and an `auxC` property of the alpha type); every other item stands beside them.
    fn avif_of_items(items: &[&[u8]], alpha: bool) -> Vec<u8> {
        if alpha {
            let auxc = boxed(b"auxC", &[&[0, 0, 0, 0][..], b"urn:mpeg:mpegB:cicp:systems:auxiliary:alpha", &[0]].concat());
            let ipma = boxed(b"ipma", &[0, 0, 0, 0, 0, 0, 0, 1, 0, 2, 1, 0x81]);
            let iref = boxed(b"iref", &[&[0, 0, 0, 0][..], &boxed(b"auxl", &[0, 2, 0, 1, 0, 1])].concat());
            avif_with(items, &iref, &boxed(b"iprp", &[boxed(b"ipco", &auxc), ipma].concat()))
        } else {
            avif_with(items, &[], &boxed(b"iprp", &[boxed(b"ipco", &[]), boxed(b"ipma", &[0, 0, 0, 0, 0, 0, 0, 0])].concat()))
        }
    }

    /// An AVIF of `items` laid one after another in one `mdat`, the first its primary item, with the `iref` and `iprp` boxes given
    /// (`iref` may be empty).
    fn avif_with(items: &[&[u8]], iref: &[u8], iprp: &[u8]) -> Vec<u8> {
        let ftyp = boxed(b"ftyp", b"avif\0\0\0\0mif1avif");
        let count = items.len() as u16;
        let infe = |id: u16| boxed(b"infe", &[&[2, 0, 0, 0][..], &id.to_be_bytes(), &[0, 0], b"av01", &[0]].concat());
        let iinf = boxed(b"iinf", &[&[0, 0, 0, 0][..], &count.to_be_bytes(), &(1..=count).flat_map(infe).collect::<Vec<u8>>()].concat());
        let meta = |at: u32| {
            let mut iloc = [&[0, 0, 0, 0, 0x44, 0][..], &count.to_be_bytes()].concat();
            let mut offset = at;
            for (id, item) in (1..=count).zip(items) {
                iloc.extend_from_slice(&[&id.to_be_bytes()[..], &[0, 0, 0, 1], &offset.to_be_bytes(), &(item.len() as u32).to_be_bytes()].concat());
                offset += item.len() as u32;
            }
            let children = [&boxed(b"pitm", &[0, 0, 0, 0, 0, 1])[..], &iinf, iref, &boxed(b"iloc", &iloc), iprp];
            boxed(b"meta", &[&[0, 0, 0, 0][..], &children.concat()].concat())
        };
        let at = (ftyp.len() + meta(0).len() + 8) as u32;
        [&ftyp[..], &meta(at), &boxed(b"mdat", &items.concat())].concat()
    }

    /// An AVIF whose primary item is `item`, and nothing else.
    fn avif_of_item(item: &[u8]) -> Vec<u8> {
        avif_of_items(&[item], false)
    }

    /// How long [`finding_the_alpha_item_reads_each_property_once`] may take. Reading the container once is a few passes over its
    /// 4.7 MiB; reading the 4 MiB property again for each of the 50,000 candidates is 195 GiB, over 40,000 times as much.
    const ALPHA_SEARCH_BOUND: std::time::Duration = std::time::Duration::from_secs(10);

    #[test]
    fn finding_the_alpha_item_reads_each_property_once() {
        // 50,000 auxiliary items of the primary item, none associated with any property, and a 4 MiB `auxC` property of another
        // type that nothing is associated with.
        let auxiliaries: Vec<u8> = (2..50_002u16).flat_map(|from| boxed(b"auxl", &[&from.to_be_bytes()[..], &[0, 1, 0, 1]].concat())).collect();
        let iref = boxed(b"iref", &[&[0, 0, 0, 0][..], &auxiliaries].concat());
        let other = boxed(b"auxC", &[&[0, 0, 0, 0][..], &vec![b'x'; 4 << 20]].concat());
        let iprp = boxed(b"iprp", &[boxed(b"ipco", &other), boxed(b"ipma", &[0, 0, 0, 0, 0, 0, 0, 0])].concat());
        let bytes = avif_with(&[&sequence_header(640, 480, 10, false, false)], &iref, &iprp);
        let budget = WORKER_BYTES - bytes.len() as u64;
        let (answer, answered) = std::sync::mpsc::channel();
        let started = std::time::Instant::now();
        std::thread::spawn(move || {
            let admitted = mixdog_imaging::decode::admit_within(&bytes, DECODE_PIXEL_LIMIT, budget);
            answer.send(admitted.map_err(|error| error.sentence().to_owned())).ok();
        });
        let admitted = answered.recv_timeout(ALPHA_SEARCH_BOUND).unwrap_or_else(|_| panic!("not admitted within {ALPHA_SEARCH_BOUND:?}"));
        eprintln!("admitted in {:?}", started.elapsed());
        admitted.unwrap();
    }

    #[test]
    fn avif_admission_follows_the_tags_primary_image_ceiling() {
        // What v1.5.5 admitted: a primary image of at most a twelfth of the budget in pixels. Phone sizes from 12 to 24 megapixels,
        // at 10 and 12 bits, plain and with super-resolution and film grain.
        let mut wrong = Vec::new();
        for (width, height) in [(4032, 3024), (3024, 4032), (4000, 3000), (4624, 3468), (5472, 3648), (5712, 4284), (6000, 4000), (8192, 8192)] {
            for depth in [10, 12] {
                for features in [false, true] {
                    let bytes = avif_of_item(&sequence_header(width, height, depth, features, features));
                    let budget = WORKER_BYTES - bytes.len() as u64;
                    let tag = u64::from(width) * u64::from(height) <= DECODE_PIXEL_LIMIT.min(budget / 12);
                    let admitted = mixdog_imaging::decode::admit_within(&bytes, DECODE_PIXEL_LIMIT, budget);
                    if admitted.is_ok() != tag {
                        wrong.push(format!("{width}x{height} {depth}-bit features {features}: tag {tag}, now {admitted:?}"));
                    }
                }
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// A 4032x3024 picture of one colour at 10 bits, 4:4:4, full range: the AV1 item libaom writes of it as a still.
    #[rustfmt::skip]
    const PHONE_SIZED_ITEM: [u8; 183] = [
        0x0a, 0x0a, 0x3c, 0x2e, 0xfe, 0xfe, 0xf3, 0xfa, 0xc0, 0x80, 0x81, 0x64, 0x32, 0xa8, 0x01, 0x1a,
        0x45, 0x00, 0x00, 0x00, 0x48, 0x00, 0x10, 0x00, 0x25, 0x0c, 0x74, 0x36, 0xc5, 0x27, 0xf2, 0xe4,
        0x56, 0x81, 0x69, 0x78, 0xca, 0x27, 0x46, 0x46, 0x8c, 0x30, 0x4f, 0x9b, 0x3b, 0x37, 0x92, 0xd2,
        0xf0, 0x8f, 0x7f, 0x4e, 0x90, 0x80, 0x7e, 0xd1, 0xd7, 0xec, 0x60, 0xc8, 0x9b, 0x56, 0xc0, 0x27,
        0x0c, 0x74, 0x36, 0xc5, 0x27, 0xf2, 0xe4, 0x56, 0x81, 0x69, 0x78, 0xca, 0x27, 0x46, 0x46, 0x8c,
        0x30, 0x45, 0x7e, 0x2b, 0xc9, 0x96, 0xca, 0x14, 0xde, 0xc3, 0x58, 0x4b, 0x25, 0x3a, 0x2c, 0x42,
        0xdd, 0x04, 0xc0, 0xdb, 0xd5, 0x32, 0x2c, 0x88, 0x25, 0x0c, 0x74, 0x36, 0xc5, 0x27, 0xf2, 0xe4,
        0x56, 0x81, 0x69, 0x78, 0xca, 0x27, 0x46, 0x46, 0x8c, 0x30, 0x4f, 0x9b, 0x3b, 0x37, 0x92, 0xd2,
        0xf0, 0x8f, 0x7f, 0x4e, 0x90, 0x80, 0x7e, 0xd1, 0xd7, 0xec, 0x60, 0xc8, 0x9b, 0x4c, 0x80, 0x0c,
        0x74, 0x36, 0xc5, 0x27, 0xf2, 0xe4, 0x56, 0x81, 0x69, 0x78, 0xca, 0x27, 0x46, 0x46, 0x8c, 0x30,
        0x45, 0x7e, 0x2b, 0xc9, 0x96, 0xca, 0x14, 0xde, 0xc3, 0x58, 0x4b, 0x25, 0x3a, 0x2c, 0x42, 0xdd,
        0x04, 0xc0, 0xdb, 0xd5, 0x32, 0x28, 0x10,
    ];

    #[test]
    fn a_phone_sized_10_bit_444_avif_is_imported() {
        // 4032x3024 at 10 bits, 4:4:4: within what v1.5.5 admitted (12.2 megapixels, a twelfth of the budget is 22).
        let bytes = avif_of_item(&PHONE_SIZED_ITEM);
        let verdict = import(&bytes).unwrap_or_else(|reject| panic!("{reject:?}"));
        assert_eq!((verdict.width, verdict.height), (4032, 3024));
    }

    #[test]
    fn an_alpha_item_whose_header_the_decoder_reads_is_admitted() {
        // An ordinary primary item, and a monochrome alpha item whose full sequence header carries timing information: the decoder
        // reads it (v1.5.5 handed it straight to the decoder), the container parser's own header reader does not.
        let bytes = avif_of_items(&[&sequence_header(640, 480, 10, false, false), &timed_monochrome_header(640, 480)], true);
        let parsed = avif_parse::read_avif(&mut std::io::Cursor::new(&bytes)).unwrap();
        assert!(parsed.alpha_item.is_some() && parsed.alpha_item_metadata().is_err(), "the parser's reader takes the alpha header");
        let budget = WORKER_BYTES - bytes.len() as u64;
        let admitted = mixdog_imaging::decode::admit_within(&bytes, DECODE_PIXEL_LIMIT, budget);
        admitted.unwrap_or_else(|error| panic!("{}", error.sentence()));
    }

    #[test]
    fn only_the_items_the_parser_loads_are_charged_as_copies() {
        // A small primary item and two other pictures of 30 MiB in one `mdat`: the parser holds the `mdat` and copies the primary
        // item out of it, nothing of the others, so 60 MiB of file leaves room for the primary, as v1.5.5 admitted it.
        let other = vec![0u8; 30 << 20];
        let primary = sequence_header(640, 480, 10, false, false);
        let bytes = avif_of_items(&[&primary, &other, &other], false);
        let budget = WORKER_BYTES - bytes.len() as u64;
        let admitted = mixdog_imaging::decode::admit_within(&bytes, DECODE_PIXEL_LIMIT, budget);
        admitted.unwrap_or_else(|error| panic!("{}", error.sentence()));
        let charged_under = bytes.len() as u64 + (1 << 20);
        assert!(!refused_within(&bytes, charged_under - 1), "{charged_under} or more charged for {} bytes", bytes.len());
        // The same with the first of them the primary's alpha plane: that one is copied out, the list it grows in charged.
        let bytes = avif_of_items(&[&primary, &other, &other], true);
        let parsed = avif_parse::read_avif(&mut std::io::Cursor::new(&bytes)).unwrap();
        assert_eq!(parsed.alpha_item.map(|alpha| alpha.len()), Some(30 << 20));
        let charged_from = bytes.len() as u64 + 3 * (30 << 20);
        assert!(refused_within(&bytes, charged_from - 1), "under {charged_from} charged for {} bytes", bytes.len());
        assert!(!refused_within(&bytes, 1 << 40), "refused whatever the budget");
    }

    #[test]
    fn the_container_preflight_is_refused_before_its_own_lists_outgrow_the_budget() {
        // 200,000 one-byte `mdat` boxes behind a picture, and 30,000 empty properties of a kind the parser does not keep: each a
        // record the preflight would list.
        let mut many_media = grey();
        for _ in 0..200_000 {
            many_media.extend_from_slice(&boxed(b"mdat", &[0]));
        }
        let many_properties = with_associated(&grey(), &vec![boxed(b"zzzz", &[]); 30_000], &[]);
        let mut wrong = Vec::new();
        for (name, bytes, budget) in [("media", many_media, 1u64 << 20), ("properties", many_properties, 256 << 10)] {
            let (decoded, grown) = peak_during(|| mixdog_imaging::decode::decode_within(&bytes, DECODE_PIXEL_LIMIT, budget));
            let sentence = decoded.err().map(|error| error.sentence().to_owned());
            eprintln!("{name}: {sentence:?} after {grown} bytes for {budget}");
            if sentence.as_deref() != Some(mixdog_imaging::error::PIXEL_LIMIT) || grown as u64 > budget {
                wrong.push(name);
            }
        }
        assert!(wrong.is_empty(), "{wrong:?}");
    }

    /// `avif` with the first child of its `meta` box of `kind` replaced by `child` (a whole box); nothing else is moved.
    fn with_meta_child(avif: &[u8], kind: &[u8; 4], child: &[u8]) -> Vec<u8> {
        let (_, meta_start, meta_end) = *children(avif).iter().find(|c| &c.0 == b"meta").expect("meta");
        let inner = &avif[meta_start + 12..meta_end];
        let mut body = avif[meta_start + 8..meta_start + 12].to_vec();
        let mut replaced = false;
        for (found, start, end) in children(inner) {
            if &found == kind && !replaced {
                body.extend_from_slice(child);
                replaced = true;
            } else {
                body.extend_from_slice(&inner[start..end]);
            }
        }
        assert!(replaced, "no {}", String::from_utf8_lossy(kind));
        [&avif[..meta_start], &boxed(b"meta", &body)[..], &avif[meta_end..]].concat()
    }

    /// A box of `kind` whose header declares `declared` bytes in all (a 64-bit size) and that holds `body`.
    fn declaring(kind: &[u8; 4], declared: u64, body: &[u8]) -> Vec<u8> {
        [&1u32.to_be_bytes()[..], kind, &declared.to_be_bytes(), body].concat()
    }

    fn grey() -> Vec<u8> {
        encode_avif(&solid(16, 8, [128, 128, 128])).unwrap()
    }

    /// What `bytes` does to a decode within the worker's budget and to an import: their answers (the decode's sentence) and the
    /// most each allocated.
    fn outcome(bytes: &[u8]) -> ((Result<(u32, u32), String>, usize), (Result<(u32, u32), mixdog_imaging::validate::Reject>, usize)) {
        let (decoded, decode_grown) = peak_during(|| mixdog_imaging::decode::decode_within(bytes, DECODE_PIXEL_LIMIT, WORKER_BYTES));
        let (verdict, import_grown) = peak_during(|| import(bytes));
        eprintln!(
            "decode: {:?} after {decode_grown} bytes; import: {:?} after {import_grown} bytes",
            decoded.as_ref().map(|d| (d.width, d.height)).map_err(|e| e.sentence().to_owned()),
            verdict.as_ref().map(|v| (v.width, v.height))
        );
        ((decoded.map(|d| (d.width, d.height)).map_err(|e| e.sentence().to_owned()), decode_grown), (verdict.map(|v| (v.width, v.height)), import_grown))
    }

    #[test]
    fn a_box_declaring_more_than_the_file_or_its_parent_holds_is_refused_before_anything_is_reserved() {
        let files = [
            // A last box declaring 200 MiB, and one declaring a terabyte, behind a picture that decodes.
            ("mdat of 200 MiB", [&grey()[..], &declaring(b"mdat", 200 << 20, &[0; 16])].concat()),
            ("mdat of a terabyte", [&grey()[..], &declaring(b"mdat", 1 << 40, &[0; 16])].concat()),
            // A property declaring 200 MiB inside a property container of a few hundred bytes.
            ("auxC of 200 MiB", with_properties(&grey(), &[declaring(b"auxC", 200 << 20, &[0; 16])])),
            // A location box declaring 200 MiB inside its `meta` box.
            ("iloc of 200 MiB", with_meta_child(&grey(), b"iloc", &declaring(b"iloc", 200 << 20, &[0; 16]))),
        ];
        let mut wrong = Vec::new();
        for (name, bytes) in files {
            eprintln!("{name}:");
            let ((decoded, decode_grown), (verdict, import_grown)) = outcome(&bytes);
            let refused =
                decoded.as_ref().is_err_and(|sentence| sentence.contains("heif: Invalid input")) && verdict == Err(mixdog_imaging::validate::Reject::Corrupt);
            if !refused || decode_grown >= 1 << 20 || import_grown >= 1 << 20 {
                wrong.push(name);
            }
        }
        assert!(wrong.is_empty(), "{wrong:?}");
    }

    #[test]
    fn what_the_container_parser_copies_is_charged_before_it_copies_it() {
        let grey = grey();
        // Sixteen million items declared in a location box of a few bytes.
        let items = with_meta_child(&grey, b"iloc", &boxed(b"iloc", &[&[2, 0, 0, 0, 0x44, 0][..], &(1u32 << 24).to_be_bytes()].concat()));
        // A 1.5 MiB auxiliary-type property associated with the primary item 250 times: a copy for every association.
        let auxiliary = boxed(b"auxC", &[&[0, 0, 0, 0][..], &vec![b'u'; 3 << 19]].concat());
        let associated = with_associated(&grey, &[auxiliary], &[0; 250]);
        // The primary item made of 200 extents of a 1 MiB `mdat` at the end of the file, each but its last byte: a copy of each.
        let extents = |at: u32| {
            let mut iloc = vec![0, 0, 0, 0, 0x44, 0, 0, 1, 0, 1, 0, 0, 0, 200];
            for _ in 0..200 {
                iloc.extend_from_slice(&at.to_be_bytes());
                iloc.extend_from_slice(&((1u32 << 20) - 1).to_be_bytes());
            }
            with_meta_child(&grey, b"iloc", &boxed(b"iloc", &iloc))
        };
        let at = extents(0).len() as u32 + 8;
        let copied = [&extents(at)[..], &boxed(b"mdat", &vec![7; 1 << 20])].concat();
        let mut wrong = Vec::new();
        for (name, bytes) in [("items", items), ("associations", associated), ("extents", copied)] {
            eprintln!("{name}:");
            let ((decoded, decode_grown), (verdict, import_grown)) = outcome(&bytes);
            let refused = decoded.as_ref().err().map(String::as_str) == Some(mixdog_imaging::error::PIXEL_LIMIT)
                && verdict == Err(mixdog_imaging::validate::Reject::TooLarge);
            if !refused || decode_grown >= 1 << 20 || import_grown >= 1 << 20 {
                wrong.push(name);
            }
        }
        assert!(wrong.is_empty(), "{wrong:?}");
    }
}

#[test]
fn an_hevc_picture_is_reported_as_invalid_with_the_decoder_sentence_a_caller_shows() {
    let heic = b"\0\0\0\x18ftypheic\0\0\0\0mif1heic";
    assert_eq!(Format::sniff(heic), Some(Format::Avif));
    let error = resize_image_buffer(heic, "heic", ResizeOptions::default()).unwrap_err();
    assert_eq!(error.class(), ErrorClass::Invalid);
    assert!(error.message().starts_with("invalid or corrupt image data: heif: "), "{}", error.message());
    assert!(error.message().contains("HEVC"), "{}", error.message());
}

#[test]
fn every_decodable_format_leaves_the_resizer_as_a_type_a_provider_takes() {
    let picture = solid(600, 300, [40, 80, 120]);
    let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="600" height="300"><rect width="600" height="300" fill="#285078"/></svg>"##.to_vec();
    // (input, media type of the output, format of the output bytes)
    let table: Vec<(&str, Vec<u8>, &str, Format)> = vec![
        ("png", png(&picture), "image/png", Format::Png),
        ("jpeg", encode_jpeg(&picture, 80, 0), "image/jpeg", Format::Jpeg),
        ("gif", encode_in_format(&picture, Format::Gif).unwrap(), "image/gif", Format::Gif),
        ("webp", encode_in_format(&picture, Format::Webp).unwrap(), "image/webp", Format::Webp),
        // The formats no model provider takes go on as the PNG of their pixels.
        ("tiff", encode_in_format(&picture, Format::Tiff).unwrap(), "image/png", Format::Png),
        ("svg", svg, "image/png", Format::Png),
        ("avif", encode_avif(&picture).unwrap(), "image/png", Format::Png),
    ];
    for (name, bytes, mime, format) in table {
        let resized = resize_image_buffer(&bytes, name, ResizeOptions::default()).unwrap().unwrap();
        assert_eq!(resized.mime, mime, "{name}");
        assert_eq!(Format::sniff(&resized.data), Some(format), "{name}: the bytes are what the type says");
        assert_eq!(format.media_type(), mime, "{name}");
        assert_eq!((resized.dimensions.display_width, resized.dimensions.display_height), (600, 300), "{name}");
    }
}

#[test]
fn each_format_names_its_own_media_type() {
    for (format, mime) in [
        (Format::Jpeg, "image/jpeg"),
        (Format::Png, "image/png"),
        (Format::Gif, "image/gif"),
        (Format::Webp, "image/webp"),
        (Format::Tiff, "image/tiff"),
        (Format::Svg, "image/svg+xml"),
        (Format::Avif, "image/avif"),
    ] {
        assert_eq!(format.media_type(), mime);
    }
}

#[test]
fn a_gzip_svg_is_read_and_a_gzip_bomb_is_refused_at_the_document_bound() {
    use std::io::Write;
    let gzip = |bytes: &[u8]| {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    };
    let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="6"><rect width="8" height="6" fill="#336699"/></svg>"##;
    let decoded = decode(&gzip(svg), DECODE_PIXEL_LIMIT).unwrap();
    assert_eq!((decoded.format, decoded.width, decoded.height), (Format::Svg, 8, 6));
    // A few KiB of gzip that inflate to more than the 64 MiB a document may have.
    let mut bomb = b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"1\" height=\"1\">".to_vec();
    bomb.resize(mixdog_imaging::svg_limits::DOCUMENT_BYTES + 4096, b' ');
    let compressed = gzip(&bomb);
    assert!(compressed.len() < 256 * 1024, "{}", compressed.len());
    let error = decode(&compressed, DECODE_PIXEL_LIMIT).unwrap_err();
    assert_eq!(error.sentence(), mixdog_imaging::svg_limits::TOO_LARGE);
    assert_eq!(error.class(), ErrorClass::Invalid);
}

#[test]
fn an_svg_nested_past_the_depth_bound_is_refused_not_recursed_into() {
    let depth = mixdog_imaging::svg_limits::DEPTH + 50;
    let deep = format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"4\" height=\"4\">{}{}</svg>", "<g>".repeat(depth), "</g>".repeat(depth));
    assert_eq!(decode(deep.as_bytes(), DECODE_PIXEL_LIMIT).unwrap_err().class(), ErrorClass::Invalid);
}

#[test]
fn file_extensions_name_the_codecs_formats_and_browsers_draw_all_but_tiff() {
    for (extension, format) in [
        ("png", Format::Png),
        ("JPG", Format::Jpeg),
        ("jpeg", Format::Jpeg),
        ("jfif", Format::Jpeg),
        ("gif", Format::Gif),
        ("webp", Format::Webp),
        ("tif", Format::Tiff),
        ("TIFF", Format::Tiff),
        ("svg", Format::Svg),
        ("avif", Format::Avif),
    ] {
        assert_eq!(Format::from_extension(extension), Some(format), "{extension}");
    }
    for extension in ["bmp", "heic", "txt", ""] {
        assert_eq!(Format::from_extension(extension), None, "{extension}");
    }
    assert_eq!(Format::browser_media_type("avif"), Some("image/avif"));
    assert_eq!(Format::browser_media_type("jpeg"), Some("image/jpeg"));
    assert_eq!(Format::browser_media_type("tiff"), None, "a browser does not draw TIFF");
    // Every format's own extensions lead back to it and to its media type.
    for format in Format::ALL {
        for extension in format.extensions() {
            assert_eq!(Format::from_extension(&extension[1..]), Some(format));
        }
        assert_eq!(Format::from_media_type(format.media_type()), Some(format));
    }
}

/// The desktop reads every image extension fact (media type, provider acceptance, browser drawing) from one generated
/// module; this renders it from the codec's table and fails when the committed file differs.
#[test]
fn the_desktop_image_table_is_rendered_from_the_codec() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../../apps/desktop/src/shared/image-types.generated.ts");
    let committed = std::fs::read_to_string(path).expect("the generated desktop table").replace("\r\n", "\n");
    assert_eq!(committed, mixdog_imaging::format_table::typescript());
}

// Attachment thumbnails: what a decode may allocate is judged from the headers first.

/// The heap as each thread sees it: what the thread holds now and the most it held since the last reset. The counts are the
/// thread's own, so tests sharing a process (as under `cargo test`; nextest runs each in a process of its own) do not count each
/// other's allocations; every decoder measured here allocates on the thread that calls it. A block freed on another thread than
/// the one that allocated it stays counted where it was allocated, which can only raise a peak.
struct CountingHeap;

thread_local! {
    static HEAP_LIVE: Cell<isize> = const { Cell::new(0) };
    static HEAP_PEAK: Cell<isize> = const { Cell::new(0) };
}

fn grew(size: usize) {
    // A thread being torn down has no counts left to keep.
    let _ = HEAP_LIVE.try_with(|live| {
        live.set(live.get() + size as isize);
        let _ = HEAP_PEAK.try_with(|peak| peak.set(peak.get().max(live.get())));
    });
}

fn shrank(size: usize) {
    let _ = HEAP_LIVE.try_with(|live| live.set(live.get() - size as isize));
}

// SAFETY: every request goes to `System` with the caller's layout and its answer is returned unchanged; the counter only observes.
unsafe impl GlobalAlloc for CountingHeap {
    // A request the system refuses still counts toward the peak (it was asked for), but is not held after.
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        grew(layout.size());
        // SAFETY: the caller upholds `GlobalAlloc::alloc`'s contract, which `System` shares.
        let block = unsafe { System.alloc(layout) };
        if block.is_null() {
            shrank(layout.size());
        }
        block
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        grew(layout.size());
        // SAFETY: the caller upholds `GlobalAlloc::alloc_zeroed`'s contract, which `System` shares.
        let block = unsafe { System.alloc_zeroed(layout) };
        if block.is_null() {
            shrank(layout.size());
        }
        block
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // The new block is counted before the old one is let go: a block that moves is held twice while it is copied.
        grew(new_size);
        // SAFETY: the caller upholds `GlobalAlloc::realloc`'s contract, which `System` shares.
        let moved = unsafe { System.realloc(ptr, layout, new_size) };
        shrank(if moved.is_null() { new_size } else { layout.size() });
        moved
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        shrank(layout.size());
        // SAFETY: the caller upholds `GlobalAlloc::dealloc`'s contract, which `System` shares.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static HEAP: CountingHeap = CountingHeap;

/// What `work` answers and the most heap this thread held during it above what it held when it started.
fn peak_during<T>(work: impl FnOnce() -> T) -> (T, usize) {
    let before = HEAP_LIVE.with(Cell::get);
    HEAP_PEAK.with(|peak| peak.set(before));
    let answer = work();
    (answer, (HEAP_PEAK.with(Cell::get) - before).max(0) as usize)
}

/// `jpeg` with its frame header saying `width` x `height`.
fn declaring(mut jpeg: Vec<u8>, width: u16, height: u16) -> Vec<u8> {
    let sof = jpeg.windows(2).position(|pair| pair[0] == 0xFF && matches!(pair[1], 0xC0 | 0xC2)).expect("a frame header");
    jpeg[sof + 5..sof + 7].copy_from_slice(&height.to_be_bytes());
    jpeg[sof + 7..sof + 9].copy_from_slice(&width.to_be_bytes());
    jpeg
}

/// A JPEG of 8x8 pixels whose frame header says `width` x `height`.
fn jpeg_declaring(width: u16, height: u16) -> Vec<u8> {
    declaring(encode_jpeg(&solid(8, 8, [90, 120, 150]), 80, 0), width, height)
}

/// A whole JPEG of mid grey, every block's DC difference and AC coded in one bit each: progressive, one DC scan of every
/// component (1 bit a block); baseline, one interleaved scan (2 bits a block). `sampling` holds each component's factors as the
/// frame header does (`0x22` is 2x2).
fn dct_jpeg(width: u16, height: u16, sampling: &[u8], progressive: bool) -> Vec<u8> {
    let count = sampling.len() as u8;
    let (h_max, v_max) = sampling.iter().fold((1, 1), |(h, v), &s| (h.max(u32::from(s >> 4)), v.max(u32::from(s & 0x0F))));
    let mcus = u32::from(width).div_ceil(8 * h_max) * u32::from(height).div_ceil(8 * v_max);
    let blocks = mcus * sampling.iter().map(|&s| u32::from(s >> 4) * u32::from(s & 0x0F)).sum::<u32>();
    let bits = if progressive { blocks } else { 2 * blocks };
    let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xDB, 0, 67, 0];
    jpeg.extend([1; 64]);
    jpeg.extend([0xFF, if progressive { 0xC2 } else { 0xC0 }, 0, 8 + 3 * count, 8]);
    jpeg.extend(height.to_be_bytes());
    jpeg.extend(width.to_be_bytes());
    jpeg.push(count);
    for (id, &factors) in sampling.iter().enumerate() {
        jpeg.extend([id as u8 + 1, factors, 0]);
    }
    // One code, `0`, for difference category 0 (DC) and for end of block (AC).
    let table = |class: u8| [&[class, 1][..], &[0; 15], &[0]].concat();
    jpeg.extend([0xFF, 0xC4, 0, 38]);
    jpeg.extend(table(0x00));
    jpeg.extend(table(0x10));
    jpeg.extend([0xFF, 0xDA, 0, 6 + 2 * count, count]);
    for id in 1..=count {
        jpeg.extend([id, 0x00]);
    }
    jpeg.extend([0, if progressive { 0 } else { 63 }, 0]);
    jpeg.extend(std::iter::repeat_n(0, (bits / 8) as usize));
    if bits % 8 != 0 {
        jpeg.push((1u8 << (8 - bits % 8)) - 1);
    }
    jpeg.extend([0xFF, 0xD9]);
    jpeg
}

fn progressive_jpeg(width: u16, height: u16, sampling: &[u8]) -> Vec<u8> {
    dct_jpeg(width, height, sampling, true)
}

/// `jpeg` with one stray byte before its frame header: the JPEG decoder skips up to three bytes between markers.
fn with_stray_byte(mut jpeg: Vec<u8>) -> Vec<u8> {
    let sof = jpeg.windows(2).position(|pair| pair[0] == 0xFF && matches!(pair[1], 0xC0 | 0xC2)).expect("a frame header");
    jpeg.insert(sof, 0x55);
    jpeg
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = flate2::Crc::new();
    crc.update(bytes);
    crc.sum()
}

fn png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let body = [&kind[..], data].concat();
    [&(data.len() as u32).to_be_bytes()[..], &body, &crc32(&body).to_be_bytes()].concat()
}

/// A PNG whose header says `width` x `height` RGBA pixels and whose data is an empty zlib stream.
fn png_declaring(width: u32, height: u32) -> Vec<u8> {
    let header = [&width.to_be_bytes()[..], &height.to_be_bytes(), &[8, 6, 0, 0, 0]].concat();
    let signature = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let empty = [0x78, 0x9c, 0x03, 0x00, 0x00, 0x00, 0x00, 0x01];
    [&signature[..], &png_chunk(b"IHDR", &header), &png_chunk(b"IDAT", &empty), &png_chunk(b"IEND", &[])].concat()
}

/// A GIF whose screen and first frame have the given sizes, with one pixel of data.
fn gif_declaring(screen: (u16, u16), frame: (u16, u16)) -> Vec<u8> {
    let mut gif = b"GIF89a".to_vec();
    gif.extend(screen.0.to_le_bytes());
    gif.extend(screen.1.to_le_bytes());
    // A global table of two colours.
    gif.extend([0x80, 0, 0, 0, 0, 0, 255, 255, 255]);
    gif.extend([0x2C, 0, 0, 0, 0]);
    gif.extend(frame.0.to_le_bytes());
    gif.extend(frame.1.to_le_bytes());
    gif.extend([0, 2, 2, 0x44, 0x01, 0, 0x3B]);
    gif
}

/// `gif` with an application extension named `name` holding `size` bytes after its screen descriptor and global colour table.
fn gif_with_extension(gif: &[u8], name: &[u8; 11], size: usize) -> Vec<u8> {
    let at = 13 + if gif[10] & 0x80 != 0 { 3 << ((gif[10] & 7) + 1) } else { 0 };
    let mut extension = [&[0x21, 0xFF, 11][..], name].concat();
    let mut left = size;
    while left > 0 {
        let step = left.min(255);
        extension.push(step as u8);
        extension.extend(std::iter::repeat_n(7, step));
        left -= step;
    }
    extension.push(0);
    [&gif[..at], &extension, &gif[at..]].concat()
}

#[test]
fn gif_metadata_is_charged_before_the_decoder_gathers_it() {
    // 12 MiB of XMP and 4 MiB of a profile no parser reads, before a small frame: the decoder gathers both as it opens, in lists
    // that grow by doubling, and copies the profile out.
    let mut gif = Vec::new();
    image::codecs::gif::GifEncoder::new(&mut gif).encode_frame(image::Frame::new(image::RgbaImage::from_pixel(16, 8, image::Rgba([30, 60, 90, 255])))).unwrap();
    let bytes = gif_with_extension(&gif_with_extension(&gif, b"XMP DataXMP", 12 << 20), b"ICCRGBG1012", 4 << 20);
    let (answer, grown) = peak_during(|| mixdog_imaging::decode::decode_within(&bytes, DECODE_PIXEL_LIMIT, 32 << 20));
    assert_eq!(answer.err().map(|error| error.sentence().to_owned()).as_deref(), Some(mixdog_imaging::error::PIXEL_LIMIT));
    assert!(grown < 1 << 20, "{grown} bytes allocated before the refusal");
    let charged = charge_of(&bytes);
    let (decoded, grown) = peak_during(|| mixdog_imaging::decode::decode_within(&bytes, DECODE_PIXEL_LIMIT, charged));
    assert_eq!(decoded.map(|decoded| (decoded.width, decoded.height)).ok(), Some((16, 8)));
    assert!(grown as u64 <= charged, "{grown} bytes held for {charged} charged");
    let budget = WORKER_BYTES - bytes.len() as u64;
    let (verdict, grown) = peak_during(|| import(&bytes));
    assert_eq!(verdict.map(|verdict| (verdict.width, verdict.height)).ok(), Some((16, 8)));
    assert!(grown as u64 <= budget, "import: {grown} bytes held for {budget}");
}

/// A lossless WebP whose header says `width` x `height` pixels (at most 16383 each: the decoder reads 16384 as 0) and holds no
/// image data.
fn webp_declaring(width: u32, height: u32) -> Vec<u8> {
    let bits = (width - 1) | (height - 1) << 14 | 1 << 28;
    [&b"RIFF"[..], &18u32.to_le_bytes(), b"WEBPVP8L", &5u32.to_le_bytes(), &[0x2f], &bits.to_le_bytes(), &[0]].concat()
}

/// Harness control: proves `CountingHeap` counts allocations so `grown <= budget` checks cannot pass on a silent meter.
#[test]
fn an_unbounded_decode_allocates_the_canvas_a_few_bytes_declare() {
    // The decode the thumbnail call used before it was bounded: its buffer is sized from the header, 4 bytes a pixel.
    let bytes = gif_declaring((2048, 2048), (1, 1));
    assert!(bytes.len() < 64);
    let (_, grown) = peak_during(|| mixdog_imaging::encode_tool_image_jpeg(&bytes, 320, 320, false, 82));
    assert!(grown >= 2048 * 2048 * 4, "{grown} bytes allocated");
}

/// A WebP chunk of `kind` holding `data`, padded to an even size.
fn webp_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut chunk = [&kind[..], &(data.len() as u32).to_le_bytes(), data].concat();
    if data.len() % 2 == 1 {
        chunk.push(0);
    }
    chunk
}

/// A WebP file of `chunks`.
fn webp_file(chunks: &[Vec<u8>]) -> Vec<u8> {
    let body = chunks.concat();
    [&b"RIFF"[..], &(body.len() as u32 + 4).to_le_bytes(), b"WEBP", &body].concat()
}

/// The `VP8X` chunk of an extended WebP: `flags` (0x02 animation, 0x08 EXIF, 0x10 alpha, 0x20 ICC) and its canvas.
fn vp8x(flags: u8, width: u32, height: u32) -> Vec<u8> {
    let (w, h) = ((width - 1).to_le_bytes(), (height - 1).to_le_bytes());
    webp_chunk(b"VP8X", &[flags, 0, 0, 0, w[0], w[1], w[2], h[0], h[1], h[2]])
}

/// The `VP8L` chunk of a lossless WebP of `picture`.
fn lossless_chunk(picture: &image::RgbaImage) -> Vec<u8> {
    let mut webp = Vec::new();
    image::codecs::webp::WebPEncoder::new_lossless(&mut webp)
        .encode(picture.as_raw(), picture.width(), picture.height(), image::ExtendedColorType::Rgba8)
        .unwrap();
    let at = webp.windows(4).position(|kind| kind == b"VP8L").expect("a VP8L chunk");
    webp[at..].to_vec()
}

/// The RGBA pixels of a `width` x `height` picture whose colour follows `seed`.
fn rgba(width: u32, height: u32, seed: u8) -> image::RgbaImage {
    image::RgbaImage::from_fn(width, height, |x, y| image::Rgba([(x % 251) as u8 ^ seed, (y % 127) as u8, seed, 255]))
}

/// An animated WebP of `frames` (each the size of the first), every frame lossless and 100 ms long.
fn animated_webp(frames: &[image::RgbaImage]) -> Vec<u8> {
    let (width, height) = frames[0].dimensions();
    let mut chunks = vec![vp8x(0x12, width, height), webp_chunk(b"ANIM", &[0; 6])];
    for frame in frames {
        let (w, h) = ((width - 1).to_le_bytes(), (height - 1).to_le_bytes());
        let header = [0, 0, 0, 0, 0, 0, w[0], w[1], w[2], h[0], h[1], h[2], 100, 0, 0, 0];
        chunks.push(webp_chunk(b"ANMF", &[&header[..], &lossless_chunk(frame)].concat()));
    }
    webp_file(&chunks)
}

/// The start of a VP8 key frame saying `width` x `height`, with no picture after it.
fn vp8_declaring(width: u16, height: u16) -> Vec<u8> {
    let tag = (16u32 << 5) | 0x10;
    [&tag.to_le_bytes()[..3], &[0x9d, 0x01, 0x2a], &width.to_le_bytes(), &height.to_le_bytes(), &[0; 32]].concat()
}

/// An 8x8 extended WebP with a `kind` chunk (`flag` set for it) whose header declares `declared` bytes that are not there.
fn webp_declaring_metadata(kind: &[u8; 4], flag: u8, declared: u32) -> Vec<u8> {
    let lie = [&kind[..], &declared.to_le_bytes()].concat();
    webp_file(&[vp8x(flag, 8, 8), lossless_chunk(&rgba(8, 8, 1)), lie])
}

fn refusal(answer: Result<mixdog_imaging::EncodedJpeg, mixdog_imaging::ImagingError>) -> Option<String> {
    answer.err().map(|error| error.sentence().to_owned())
}

#[test]
fn a_thumbnail_of_a_small_file_declaring_a_huge_canvas_is_refused_before_the_canvas_is_allocated() {
    let bombs = [
        ("jpeg", jpeg_declaring(16383, 16383)),
        ("png", png_declaring(16383, 16383)),
        ("gif screen", gif_declaring((16383, 16383), (1, 1))),
        // A screen the bound takes, and a first frame beyond it read into a buffer of its own.
        ("gif frame beyond its screen", gif_declaring((4096, 4096), (16383, 16383))),
        ("webp", webp_declaring(16383, 16383)),
        // The JPEG decoder skips the stray byte and reaches the frame; so must what counts its coefficient planes.
        ("progressive jpeg after a stray byte", with_stray_byte(declaring(progressive_jpeg(8, 8, &YCC_444), 8192, 8192))),
        // An ICC profile or EXIF block is allocated at the size its chunk declares before it is read.
        ("webp icc profile", webp_declaring_metadata(b"ICCP", 0x20, 300 << 20)),
        ("webp exif", webp_declaring_metadata(b"EXIF", 0x08, 300 << 20)),
    ];
    for (name, bytes) in bombs {
        assert!(bytes.len() < 1024, "{name}: {} bytes", bytes.len());
        let (answer, grown) = peak_during(|| mixdog_imaging::encode_attachment_thumbnail(&bytes, 320, 82));
        assert_eq!(refusal(answer).as_deref(), Some(mixdog_imaging::error::PIXEL_LIMIT), "{name}");
        assert!(grown < 1024 * 1024, "{name}: {grown} bytes allocated");
    }
}

#[test]
fn a_webp_whose_embedded_frame_is_larger_than_its_canvas_is_refused_before_the_frame_is_allocated() {
    // The lossy decoder allocates the planes of the frame its own header declares (384 MiB here) before it compares them
    // with the canvas or the animation frame they belong to.
    let still = webp_file(&[vp8x(0, 16, 16), webp_chunk(b"VP8 ", &vp8_declaring(16383, 16383))]);
    let frame = [&[0, 0, 0, 0, 0, 0, 15, 0, 0, 15, 0, 0, 100, 0, 0, 0][..], &webp_chunk(b"VP8 ", &vp8_declaring(16383, 16383))].concat();
    let animated = webp_file(&[vp8x(0x02, 16, 16), webp_chunk(b"ANIM", &[0; 6]), webp_chunk(b"ANMF", &frame)]);
    for (name, bytes) in [("still", still), ("animated", animated)] {
        let (answer, grown) = peak_during(|| mixdog_imaging::encode_attachment_thumbnail(&bytes, 320, 82));
        let sentence = refusal(answer).unwrap_or_else(|| panic!("{name}: decoded"));
        assert_ne!(sentence, mixdog_imaging::error::PIXEL_LIMIT, "{name}");
        assert!(grown < 1024 * 1024, "{name}: {grown} bytes allocated");
    }
}

#[test]
fn a_webp_whose_first_frame_carries_metadata_is_never_asked_for_it() {
    // The decoder files chunks of the first animation frame as the image's own where it has none of their kind, and allocates a
    // profile or EXIF block filed so at its declared size (300 MiB here) when asked for it. The decode reads both from the image's
    // own chunks instead: a frame that starts with no picture is refused, one that does is decoded, and neither allocates the lie.
    let header = [0, 0, 0, 0, 0, 0, 15, 0, 0, 15, 0, 0, 100, 0, 0, 0];
    let lie = |kind: &[u8; 4]| [&kind[..], &(300u32 << 20).to_le_bytes()].concat();
    let first_chunk = [&header[..], &lie(b"ICCP")].concat();
    let after_the_picture = [&header[..], &lossless_chunk(&rgba(16, 16, 1)), &lie(b"EXIF")].concat();
    for (name, frame, decodes) in [("profile as the first chunk", first_chunk, false), ("exif after the picture", after_the_picture, true)] {
        let bytes = webp_file(&[vp8x(0x02, 16, 16), webp_chunk(b"ANIM", &[0; 6]), webp_chunk(b"ANMF", &frame)]);
        assert!(bytes.len() < 1024, "{name}: {} bytes", bytes.len());
        let (answer, grown) = peak_during(|| mixdog_imaging::encode_attachment_thumbnail(&bytes, 320, 82));
        assert_eq!(answer.is_ok(), decodes, "{name}");
        assert!(grown < 1024 * 1024, "{name}: {grown} bytes allocated");
    }
}

#[test]
fn a_webp_whose_decoder_files_metadata_where_its_cursor_stands_holds_no_more_than_charged() {
    // The decoder reads the second chunk header of the first animation frame where its cursor stands, inside the first chunk's data,
    // and files what it reads there at the place the second chunk starts: a 300 MiB profile or EXIF block here, allocated whole when
    // asked for. Walking the frame by its chunk sizes finds the frame's picture at that place.
    let header = [0, 0, 0, 0, 0, 0, 15, 0, 0, 15, 0, 0, 100, 0, 0, 0];
    for kind in [b"ICCP", b"EXIF"] {
        let hidden = [&kind[..], &(300u32 << 20).to_le_bytes()].concat();
        let frame = [&header[..], &webp_chunk(b"XTRA", &hidden), &lossless_chunk(&rgba(16, 16, 1))].concat();
        let bytes = webp_file(&[vp8x(0x02, 16, 16), webp_chunk(b"ANIM", &[0; 6]), webp_chunk(b"ANMF", &frame)]);
        let charged = charge_of(&bytes);
        let (decoded, grown) = peak_during(|| mixdog_imaging::decode::decode_within(&bytes, DECODE_PIXEL_LIMIT, charged));
        // The frame starts with no picture, so the decoder refuses it once it reads it.
        assert!(decoded.is_err(), "{kind:?}");
        assert!(grown as u64 <= charged, "{kind:?}: {grown} bytes held for {charged} charged");
    }
}

/// An ICC profile of the colour space `space` (`RGB ` or `CMYK`) connected through XYZ, holding `tags` in order.
fn icc_profile(space: &[u8; 4], tags: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
    let fixed = |v: f64| ((v * 65536.0).round() as i32).to_be_bytes();
    let table = 4 + tags.len() * 12;
    let mut data_at = 128 + table;
    let (mut table_bytes, mut payload) = (((tags.len()) as u32).to_be_bytes().to_vec(), Vec::new());
    for (kind, data) in tags {
        table_bytes.extend_from_slice(*kind);
        table_bytes.extend_from_slice(&(data_at as u32).to_be_bytes());
        table_bytes.extend_from_slice(&(data.len() as u32).to_be_bytes());
        payload.extend_from_slice(data);
        data_at += data.len();
    }
    let mut header = vec![0u8; 128];
    header[8..12].copy_from_slice(&0x0210_0000u32.to_be_bytes());
    header[12..16].copy_from_slice(if space == b"CMYK" { b"prtr" } else { b"mntr" });
    header[16..20].copy_from_slice(space);
    header[20..24].copy_from_slice(b"XYZ ");
    header[36..40].copy_from_slice(b"acsp");
    header[68..72].copy_from_slice(&fixed(0.9642));
    header[72..76].copy_from_slice(&fixed(1.0));
    header[76..80].copy_from_slice(&fixed(0.8249));
    let mut profile = [header, table_bytes, payload].concat();
    let size = profile.len() as u32;
    profile[..4].copy_from_slice(&size.to_be_bytes());
    profile
}

/// The tags of a matrix/TRC display profile with sRGB primaries (D50 adapted) and the identity tone curve.
fn linear_srgb_tags() -> Vec<(&'static [u8; 4], Vec<u8>)> {
    let fixed = |v: f64| ((v * 65536.0).round() as i32).to_be_bytes();
    let xyz = |x: f64, y: f64, z: f64| [b"XYZ \0\0\0\0".as_slice(), &fixed(x), &fixed(y), &fixed(z)].concat();
    vec![
        (b"wtpt", xyz(0.9642, 1.0, 0.8249)),
        (b"rXYZ", xyz(0.4360747, 0.2225045, 0.0139322)),
        (b"gXYZ", xyz(0.3850649, 0.7168786, 0.0971045)),
        (b"bXYZ", xyz(0.1430804, 0.0606169, 0.7141733)),
        (b"rTRC", b"curv\0\0\0\0\0\0\0\0".to_vec()),
        (b"gTRC", b"curv\0\0\0\0\0\0\0\0".to_vec()),
        (b"bTRC", b"curv\0\0\0\0\0\0\0\0".to_vec()),
    ]
}

/// A matrix/TRC display profile with sRGB primaries (D50 adapted) and the identity tone curve.
fn linear_srgb_profile() -> Vec<u8> {
    icc_profile(b"RGB ", &linear_srgb_tags())
}

/// A `mluc` text tag of `records` records that all name one string of `units` UTF-16 code units.
fn shared_description(records: u32, units: usize) -> Vec<u8> {
    let string_at = 16 + 12 * records;
    let mut tag = [&b"mluc\0\0\0\0"[..], &records.to_be_bytes(), &12u32.to_be_bytes()].concat();
    for _ in 0..records {
        tag.extend_from_slice(b"enUS");
        tag.extend_from_slice(&(units as u32 * 2).to_be_bytes());
        tag.extend_from_slice(&string_at.to_be_bytes());
    }
    tag.extend(std::iter::repeat_n([0, b'A'], units).flatten());
    tag
}

/// An `mft1` table from `inputs` channels to three, `grid` points a side, every point of which gives `value`.
fn lut8(inputs: u8, grid: u8, value: [u8; 3]) -> Vec<u8> {
    let mut tag = [&b"mft1\0\0\0\0"[..], &[inputs, 3, grid, 0]].concat();
    for entry in [1i32 << 16, 0, 0, 0, 1 << 16, 0, 0, 0, 1 << 16] {
        tag.extend_from_slice(&entry.to_be_bytes());
    }
    for _ in 0..inputs {
        tag.extend(0..=255u8);
    }
    for _ in 0..usize::from(grid).pow(u32::from(inputs)) {
        tag.extend_from_slice(&value);
    }
    for _ in 0..3 {
        tag.extend(0..=255u8);
    }
    tag
}

/// The linear sRGB display profile with a perceptual table of `grid` points a side as well, and the bytes of that table.
fn rgb_table_profile(grid: u8) -> (Vec<u8>, usize) {
    let table = lut8(3, grid, [200, 90, 40]);
    let length = table.len();
    let mut tags = linear_srgb_tags();
    tags.push((b"A2B0", table));
    (icc_profile(b"RGB ", &tags), length)
}

/// `png` with `chunk` after its header.
fn png_with(png: &[u8], chunk: &[u8]) -> Vec<u8> {
    // The signature and the header chunk.
    let at = 8 + 25;
    [&png[..at], chunk, &png[at..]].concat()
}

/// `png` with an `iCCP` chunk of `profile` after its header.
fn png_with_profile(png: &[u8], profile: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut zlib = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
    zlib.write_all(profile).unwrap();
    png_with_deflated_profile(png, &zlib.finish().unwrap())
}

/// [`png_with_profile`] of a profile given as its zlib stream.
fn png_with_deflated_profile(png: &[u8], profile: &[u8]) -> Vec<u8> {
    png_with(png, &png_chunk(b"iCCP", &[&b"icc\0\0"[..], profile].concat()))
}

/// The zlib stream of `length` zeros. One MiB of them is deflated once, flushed so that it stands on its own, and repeated.
fn zlib_of_zeros(length: usize) -> Vec<u8> {
    use flate2::{Compress, Compression, FlushCompress};
    const BLOCK: usize = 1 << 20;
    let deflated = |zeros: usize, flush| {
        let mut out = Vec::with_capacity(BLOCK / 64);
        let mut deflate = Compress::new(Compression::best(), false);
        deflate.compress_vec(&vec![0; zeros], &mut out, flush).unwrap();
        assert!(deflate.total_in() == zeros as u64 && out.len() < out.capacity(), "the block is deflated whole");
        out
    };
    let mut stream = vec![0x78, 0x01];
    stream.extend(deflated(BLOCK, FlushCompress::Full).repeat(length / BLOCK));
    stream.extend(deflated(length % BLOCK, FlushCompress::Finish));
    // The Adler-32 of `length` zeros.
    stream.extend((((length % 65_521) as u32) << 16 | 1).to_be_bytes());
    stream
}

/// A TIFF EXIF block whose only entry is the orientation `value`.
fn exif_orientation(value: u8) -> Vec<u8> {
    vec![b'I', b'I', 42, 0, 8, 0, 0, 0, 1, 0, 0x12, 0x01, 3, 0, 1, 0, 0, 0, value, 0, 0, 0, 0, 0, 0, 0]
}

#[test]
fn a_png_or_webp_profile_and_orientation_still_reach_the_picture() {
    // Light-linear 128/255 is 188 on the sRGB curve.
    let grey = solid(16, 8, [128, 128, 128]);
    let tagged_png = png_with(&png_with_profile(&png(&grey), &linear_srgb_profile()), &png_chunk(b"eXIf", &exif_orientation(6)));
    let picture = image::RgbaImage::from_pixel(16, 8, image::Rgba([128, 128, 128, 255]));
    let tagged_webp = webp_file(&[
        vp8x(0x20 | 0x08 | 0x10, 16, 8),
        webp_chunk(b"ICCP", &linear_srgb_profile()),
        lossless_chunk(&picture),
        webp_chunk(b"EXIF", &exif_orientation(6)),
    ]);
    for (name, bytes, orientation) in [("png", tagged_png, 6), ("webp", tagged_webp, 6)] {
        let decoded = decode(&bytes, DECODE_PIXEL_LIMIT).unwrap_or_else(|error| panic!("{name}: {}", error.sentence()));
        assert_eq!(decoded.orientation, orientation, "{name}");
        let channels = decoded.raster.channels();
        for pixel in decoded.raster.data.chunks_exact(channels) {
            assert!(pixel[..3].iter().all(|v| v.abs_diff(188) <= 8), "{name}: {pixel:?}");
        }
    }
}

#[test]
fn a_png_profile_is_inflated_once_within_what_the_picture_leaves_and_never_for_admission() {
    // 16 MiB of profile from 16 KiB of file beside a picture of one pixel: within a budget of 40 MiB it may be inflated once, never
    // twice, and admission inflates none of it.
    const BUDGET: u64 = 40 << 20;
    let bytes = png_with_deflated_profile(&png(&solid(1, 1, [10, 20, 30])), &zlib_of_zeros(16 << 20));
    assert!(bytes.len() < 64 << 10, "{} bytes", bytes.len());
    let (admitted, grown) = peak_during(|| mixdog_imaging::decode::admit_within(&bytes, DECODE_PIXEL_LIMIT, BUDGET));
    assert!(admitted.is_ok());
    assert!(grown < 1024 * 1024, "admission: {grown} bytes allocated");
    let (decoded, grown) = peak_during(|| mixdog_imaging::decode::decode_within(&bytes, DECODE_PIXEL_LIMIT, BUDGET));
    assert!(decoded.is_ok());
    assert!(grown as u64 <= BUDGET, "decode: {grown} bytes held for {BUDGET} charged");
}

/// An RGBA APNG of `frames` transparent frames, each the whole `width` x `height` canvas, the first the default image.
fn apng(width: u32, height: u32, frames: u32) -> Vec<u8> {
    let data = zlib_of_zeros(height as usize * (1 + width as usize * 4));
    let control = |sequence: u32| [&sequence.to_be_bytes()[..], &width.to_be_bytes(), &height.to_be_bytes(), &[0; 8], &[0, 1, 0, 10, 0, 0]].concat();
    let header = [&width.to_be_bytes()[..], &height.to_be_bytes(), &[8, 6, 0, 0, 0]].concat();
    let signature = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let mut out = [&signature[..], &png_chunk(b"IHDR", &header), &png_chunk(b"acTL", &[&frames.to_be_bytes()[..], &[0; 4]].concat())].concat();
    let mut sequence = 0u32;
    for frame in 0..frames {
        out.extend(png_chunk(b"fcTL", &control(sequence)));
        sequence += 1;
        if frame == 0 {
            out.extend(png_chunk(b"IDAT", &data));
        } else {
            out.extend(png_chunk(b"fdAT", &[&sequence.to_be_bytes()[..], &data].concat()));
            sequence += 1;
        }
    }
    out.extend(png_chunk(b"IEND", &[]));
    out
}

#[test]
fn an_apng_beside_a_large_profile_is_imported_within_the_worker_budget() {
    // 144 MiB of profile from a small file beside a 4096x4096 animation: with the canvases and frame buffers (64 MiB each) an
    // animation decoder holds, beyond what one import may hold; the frames alone are not.
    let bytes = png_with_deflated_profile(&apng(4096, 4096, 2), &zlib_of_zeros(144 << 20));
    assert!(bytes.len() < 1 << 20, "{} bytes", bytes.len());
    let budget = mixdog_image_egress::admission::WORKER_BYTES - bytes.len() as u64;
    let cancel = mixdog_image_egress::admission::Cancel::default();
    let (validated, grown) = peak_during(|| mixdog_imaging::validate::validate(&bytes, mixdog_image_egress::admission::global(), &cancel));
    assert!(grown as u64 <= budget, "{grown} bytes held for {budget} charged");
    let validated = validated.expect("imported");
    assert_eq!((validated.width, validated.height, validated.frames), (4096, 4096, 2));
}

#[test]
fn a_thumbnail_takes_up_to_the_largest_picture_image_import_takes() {
    // Whole pictures at the bound decode and are scaled; a header one pixel beyond is refused.
    let canvas = solid(4096, 4096, [40, 160, 90]);
    let within = [
        ("jpeg", dct_jpeg(8192, 8192, &YCC_420, false)),
        ("png", blank_png(4096, 4096, 3, 8)),
        ("gif", encode_in_format(&canvas, Format::Gif).unwrap()),
        ("webp", encode_in_format(&canvas, Format::Webp).unwrap()),
    ];
    drop(canvas);
    for (name, bytes) in within {
        let thumbnail = mixdog_imaging::encode_attachment_thumbnail(&bytes, 320, 82).unwrap_or_else(|error| panic!("{name}: {}", error.sentence()));
        assert_eq!((thumbnail.width, thumbnail.height), (320, 320), "{name}");
    }
    let beyond = [
        ("jpeg", jpeg_declaring(8193, 8192)),
        ("png", png_declaring(4097, 4096)),
        ("gif", gif_declaring((4097, 4096), (1, 1))),
        ("webp", webp_declaring(4097, 4096)),
    ];
    for (name, bytes) in beyond {
        assert_eq!(refusal(mixdog_imaging::encode_attachment_thumbnail(&bytes, 320, 82)).as_deref(), Some(mixdog_imaging::error::PIXEL_LIMIT), "{name}");
    }
}

/// Whether `bytes` are refused from their headers as beyond `budget`.
fn refused_within(bytes: &[u8], budget: u64) -> bool {
    matches!(mixdog_imaging::decode::admit_within(bytes, DECODE_PIXEL_LIMIT, budget), Err(error) if error.sentence() == mixdog_imaging::error::PIXEL_LIMIT)
}

/// The budget `decode_within` charges `bytes` from their headers: the least it does not refuse them within.
fn charge_of(bytes: &[u8]) -> u64 {
    let (mut low, mut high) = (0u64, 1u64 << 40);
    assert!(!refused_within(bytes, high));
    while low + 1 < high {
        let middle = low + (high - low) / 2;
        if refused_within(bytes, middle) {
            low = middle;
        } else {
            high = middle;
        }
    }
    high
}

/// Bits from the low bit of each byte up, as a lossless WebP stream holds them.
#[derive(Default)]
struct Bits {
    bytes: Vec<u8>,
    used: usize,
}

impl Bits {
    fn put(&mut self, value: u32, count: u32) {
        for bit in 0..count {
            if self.used % 8 == 0 {
                self.bytes.push(0);
            }
            let last = self.bytes.len() - 1;
            self.bytes[last] |= (((value >> bit) & 1) as u8) << (self.used % 8);
            self.used += 1;
        }
    }

    /// A code of one symbol, read from no bits.
    fn single(&mut self, symbol: u32) {
        self.put(1, 1);
        self.put(0, 1);
        if symbol < 2 {
            self.put(0, 1);
            self.put(symbol, 1);
        } else {
            self.put(1, 1);
            self.put(symbol, 8);
        }
    }

    /// A code giving the first 256 symbols 8 bits each, written in 53 bits: its code lengths all come from a code of one symbol (8).
    fn bytes_code(&mut self) {
        const ORDER: [u32; 12] = [17, 18, 0, 1, 2, 3, 4, 5, 16, 6, 7, 8];
        self.put(0, 1);
        self.put(12 - 4, 4);
        for symbol in ORDER {
            self.put(u32::from(symbol == 8), 3);
        }
        self.put(1, 1);
        self.put(3, 3);
        self.put(256 - 2, 8);
    }
}

/// A lossless `width` x `height` WebP of one colour whose entropy image names `groups` groups of codes: every group but the last
/// holds four codes of 256 symbols (a kilobyte of table each for the decoder), the last the codes of single symbols the pixels use.
fn webp_naming_groups(width: u32, height: u32, groups: u32) -> Vec<u8> {
    let mut bits = Bits::default();
    bits.put(0x2f, 8);
    bits.put(width - 1, 14);
    bits.put(height - 1, 14);
    bits.put(1, 1);
    bits.put(0, 3);
    // No transform, no colour cache; an entropy image of 512x512 blocks, each naming the last group.
    bits.put(0, 1);
    bits.put(0, 1);
    bits.put(1, 1);
    bits.put(7, 3);
    bits.put(0, 1);
    for symbol in [(groups - 1) & 0xFF, (groups - 1) >> 8, 0, 0, 0] {
        bits.single(symbol);
    }
    for _ in 1..groups {
        for _ in 0..4 {
            bits.bytes_code();
        }
        bits.single(0);
    }
    for symbol in [120, 40, 200, 255, 0] {
        bits.single(symbol);
    }
    webp_file(&[webp_chunk(b"VP8L", &bits.bytes)])
}

#[test]
fn a_gif_or_webp_decode_holds_no_more_than_its_headers_are_charged() {
    let pixels = rgba(640, 480, 30).into_raw();
    let opaque = Raster { width: 640, height: 480, has_alpha: false, data: pixels.as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2]]).collect() };
    let picture = Raster { width: 640, height: 480, has_alpha: true, data: pixels };
    let mut lossless = Vec::new();
    image::codecs::webp::WebPEncoder::new_lossless(&mut lossless).encode(&picture.data, 640, 480, image::ExtendedColorType::Rgba8).unwrap();
    let cases = [
        ("gif", encode_in_format(&picture, Format::Gif).unwrap()),
        ("lossy webp", encode_in_format(&opaque, Format::Webp).unwrap()),
        ("lossy webp with alpha", encode_in_format(&picture, Format::Webp).unwrap()),
        ("lossless webp", lossless),
        ("animated webp", animated_webp(&[rgba(640, 480, 10), rgba(640, 480, 200)])),
        // Four megabytes of code tables from 27 kilobytes of stream, beside a picture of a megabyte.
        ("lossless webp naming a thousand groups of codes", webp_naming_groups(640, 480, 1000)),
    ];
    for (name, bytes) in cases {
        let charged = charge_of(&bytes);
        let (decoded, grown) = peak_during(|| mixdog_imaging::decode::decode_within(&bytes, DECODE_PIXEL_LIMIT, charged));
        let decoded = decoded.unwrap_or_else(|error| panic!("{name}: {}", error.sentence()));
        assert_eq!((decoded.width, decoded.height), (640, 480), "{name}");
        assert!(grown as u64 <= charged, "{name}: {grown} bytes held for {charged} charged");
    }
    let one_colour = mixdog_imaging::decode::decode_within(&webp_naming_groups(640, 480, 1000), DECODE_PIXEL_LIMIT, u64::MAX).unwrap();
    assert!(one_colour.raster.data.as_chunks::<4>().0.iter().all(|pixel| *pixel == [40, 120, 200, 255]));
}

#[test]
fn an_animated_webp_is_imported_with_every_frame_decoded_within_the_budget() {
    let bytes = animated_webp(&[rgba(640, 480, 10), rgba(640, 480, 200)]);
    let budget = WORKER_BYTES - bytes.len() as u64;
    let (validated, grown) = peak_during(|| import(&bytes));
    let validated = validated.expect("imported");
    assert_eq!((validated.width, validated.height, validated.frames), (640, 480, 2));
    // Every frame is decoded: at least the canvas the frames are drawn on and the RGBA picture handed out of it.
    assert!(grown as u64 >= 2 * 640 * 480 * 4 && grown as u64 <= budget, "{grown} bytes held for {budget} charged");
    let (thumbnail, grown) = peak_during(|| mixdog_imaging::encode_attachment_thumbnail(&bytes, 320, 82));
    let thumbnail = thumbnail.expect("a thumbnail");
    assert_eq!((thumbnail.width, thumbnail.height), (320, 240));
    assert!(grown as u64 <= WORKER_BYTES, "{grown} bytes held");
}

const YCC_420: [u8; 3] = [0x22, 0x11, 0x11];
const YCC_444: [u8; 3] = [0x11, 0x11, 0x11];

#[test]
fn a_thumbnail_of_a_small_progressive_jpeg_declaring_a_large_frame_is_refused_before_its_coefficients_are_allocated() {
    // Within the pixel limit, and its output alone (192 MiB) within the budget: the coefficient planes (192 or 384 MiB more) are not.
    for (name, sampling) in [("4:2:0", &YCC_420), ("4:4:4", &YCC_444)] {
        let bytes = declaring(progressive_jpeg(8, 8, sampling), 8192, 8192);
        assert!(bytes.len() < 1024, "{name}: {} bytes", bytes.len());
        let (answer, grown) = peak_during(|| mixdog_imaging::encode_attachment_thumbnail(&bytes, 320, 82));
        assert_eq!(refusal(answer).as_deref(), Some(mixdog_imaging::error::PIXEL_LIMIT), "{name}");
        assert!(grown < 1024 * 1024, "{name}: {grown} bytes allocated");
    }
}

#[test]
fn a_progressive_jpeg_decode_holds_what_its_headers_are_charged() {
    // 4:2:0 at 512x512: 3 bytes a pixel of RGB and 3 of coefficients (1.5 samples a pixel, 2 bytes each), with the decoder's rows
    // and tables beside them.
    let bytes = progressive_jpeg(512, 512, &YCC_420);
    let charged = charge_of(&bytes);
    assert!(charged > 6 * 512 * 512, "{charged} charged");
    let (decoded, grown) = peak_during(|| mixdog_imaging::decode::decode_within(&bytes, DECODE_PIXEL_LIMIT, charged));
    let decoded = decoded.expect("a progressive picture within its budget");
    assert_eq!((decoded.width, decoded.height), (512, 512));
    assert!(decoded.raster.data.iter().all(|&value| value.abs_diff(128) <= 1));
    assert!(grown as u64 >= 6 * 512 * 512 && grown as u64 <= charged, "{grown} bytes held for {charged} charged");
    // A baseline picture that size is charged no coefficient planes.
    let baseline = encode_jpeg(&solid(512, 512, [90, 120, 150]), 80, 0);
    let charged = charge_of(&baseline);
    assert!(charged < 3 * 512 * 512 + (512 << 10), "{charged} charged");
    let (decoded, grown) = peak_during(|| mixdog_imaging::decode::decode_within(&baseline, DECODE_PIXEL_LIMIT, charged));
    assert!(decoded.is_ok());
    assert!(grown as u64 <= charged, "{grown} bytes held for {charged} charged");
}

#[test]
fn the_largest_progressive_jpeg_the_budgets_hold_is_decoded_within_them_and_one_mcu_row_more_is_refused() {
    // 8192 wide, 4:2:0: 6 bytes a pixel of RGB and coefficients, and 2.2 MiB of the decoder's rows and the 126 KiB of scan beside
    // them. 8192x5376 is the tallest within 255 MiB, for the thumbnail and for import (whose budget is less the file).
    let largest = progressive_jpeg(8192, 5376, &YCC_420);
    let beyond = progressive_jpeg(8192, 5392, &YCC_420);
    let (thumbnail, grown) = peak_during(|| mixdog_imaging::encode_attachment_thumbnail(&largest, 320, 82));
    assert_eq!(thumbnail.map(|thumbnail| (thumbnail.width, thumbnail.height)).ok(), Some((320, 210)));
    assert!(grown as u64 <= WORKER_BYTES, "thumbnail: {grown} bytes held");
    assert_eq!(refusal(mixdog_imaging::encode_attachment_thumbnail(&beyond, 320, 82)).as_deref(), Some(mixdog_imaging::error::PIXEL_LIMIT));
    let budget = WORKER_BYTES - largest.len() as u64;
    let (imported, grown) = peak_during(|| import(&largest));
    assert_eq!(imported.map(|imported| (imported.width, imported.height)).ok(), Some((8192, 5376)));
    assert!(grown as u64 <= budget, "import: {grown} bytes held for {budget}");
    drop(largest);
    assert_eq!(import(&beyond).err(), Some(mixdog_imaging::validate::Reject::TooLarge));
}

const WORKER_BYTES: u64 = mixdog_image_egress::admission::WORKER_BYTES;

fn import(bytes: &[u8]) -> Result<mixdog_imaging::validate::Validated, mixdog_imaging::validate::Reject> {
    mixdog_imaging::validate::validate(bytes, mixdog_image_egress::admission::global(), &mixdog_image_egress::admission::Cancel::default())
}

#[test]
fn a_gif_frame_far_beyond_its_screen_is_refused_before_its_palette_indices_are_allocated() {
    // A 1x1 screen and an 8192x8000 frame whose data stops after two bytes: the frame's RGBA (250 MiB) fits the budget, but the
    // palette indices it is converted from (62.5 MiB) are allocated beside it before the cut is found.
    let bytes = gif_declaring((1, 1), (8192, 8000));
    let (verdict, grown) = peak_during(|| import(&bytes));
    assert_eq!(verdict.err(), Some(mixdog_imaging::validate::Reject::TooLarge));
    assert!(grown < 1024 * 1024, "import: {grown} bytes allocated");
    let (answer, grown) = peak_during(|| mixdog_imaging::encode_attachment_thumbnail(&bytes, 320, 82));
    assert_eq!(refusal(answer).as_deref(), Some(mixdog_imaging::error::PIXEL_LIMIT));
    assert!(grown < 1024 * 1024, "thumbnail: {grown} bytes allocated");
}

#[test]
fn a_gif_frame_beyond_its_screen_that_fits_with_its_palette_indices_is_imported_within_the_budget() {
    // A 1x1 screen and a whole 7168x7000 frame: 191 MiB of RGBA and 48 MiB of palette indices.
    let mut bytes = Vec::new();
    image::codecs::gif::GifEncoder::new(&mut bytes)
        .encode_frame(image::Frame::new(image::RgbaImage::from_pixel(7168, 7000, image::Rgba([30, 60, 90, 255]))))
        .unwrap();
    bytes[6..10].copy_from_slice(&[1, 0, 1, 0]);
    let budget = WORKER_BYTES - bytes.len() as u64;
    let (verdict, grown) = peak_during(|| import(&bytes));
    let verdict = verdict.expect("imported");
    assert_eq!((verdict.width, verdict.height, verdict.frames), (1, 1, 1));
    assert!(grown as u64 >= 7168 * 7000 * 5 && grown as u64 <= budget, "{grown} bytes held for {budget}");
}

/// A PNG of `width` x `height` pixels of `channels` (3 or 4) samples of `depth` bits, every one zero, its rows unfiltered.
fn blank_png(width: u32, height: u32, channels: usize, depth: u8) -> Vec<u8> {
    blank_png_laced(width, height, channels, depth, false)
}

/// [`blank_png`], its rows in the seven Adam7 passes when `interlaced`.
fn blank_png_laced(width: u32, height: u32, channels: usize, depth: u8, interlaced: bool) -> Vec<u8> {
    let row = |columns: usize| 1 + columns * channels * usize::from(depth / 8);
    let (width_, height_) = (width as usize, height as usize);
    // Each pass: its first column and row, and the step between them.
    let passes: &[(usize, usize, usize, usize)] =
        if interlaced { &[(0, 0, 8, 8), (4, 0, 8, 8), (0, 4, 4, 8), (2, 0, 4, 4), (0, 2, 2, 4), (1, 0, 2, 2), (0, 1, 1, 2)] } else { &[(0, 0, 1, 1)] };
    let samples: usize = passes
        .iter()
        .map(|&(x, y, dx, dy)| (width_.saturating_sub(x).div_ceil(dx), height_.saturating_sub(y).div_ceil(dy)))
        .filter(|&(columns, rows)| columns > 0 && rows > 0)
        .map(|(columns, rows)| row(columns) * rows)
        .sum();
    let colour = if channels == 4 { 6 } else { 2 };
    let header = [&width.to_be_bytes()[..], &height.to_be_bytes(), &[depth, colour, 0, 0, u8::from(interlaced)]].concat();
    let signature = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    [&signature[..], &png_chunk(b"IHDR", &header), &png_chunk(b"IDAT", &zlib_of_zeros(samples)), &png_chunk(b"IEND", &[])].concat()
}

#[test]
fn a_png_whose_row_buffer_moves_as_it_grows_is_refused_before_it_can_hold_both() {
    // 4194304x4 RGBA, 8 bits, at the canvas limit: 64 MiB of picture, and the reader's buffer of inflated rows grows from 64 MiB to
    // 128 MiB with the 64 MiB still held: 256 MiB at once.
    let still = blank_png(4_194_304, 4, 4, 8);
    let (answer, grown) = peak_during(|| mixdog_imaging::encode_attachment_thumbnail(&still, 320, 82));
    assert_eq!(refusal(answer).as_deref(), Some(mixdog_imaging::error::PIXEL_LIMIT));
    assert!(grown < 1 << 20, "thumbnail: {grown} bytes allocated");
    let (verdict, grown) = peak_during(|| import(&still));
    assert_eq!(verdict.err(), Some(mixdog_imaging::validate::Reject::TooLarge));
    assert!(grown < 1 << 20, "import: {grown} bytes allocated");
    drop(still);
    let animation = apng(4_194_304, 4, 2);
    let (verdict, grown) = peak_during(|| import(&animation));
    assert_eq!(verdict.err(), Some(mixdog_imaging::validate::Reject::TooLarge));
    assert!(grown < 1 << 20, "animation: {grown} bytes allocated");
}

/// The canvas limit's pixels in rows of every length from one row to 13, then 16 and 128, at `depth` bits, `interlaced` or not. A
/// row is not refused for its length: each picture is decoded when what it is charged (its frame, the 8-bit copy, the row buffer at
/// the size the reader grows it to and the fit) is within the budget its bytes leave, and refused before its frame is allocated
/// when it is not; one decoded holds no more than the budget.
fn png_geometries_near_the_canvas_limit_hold_no_more_than_they_are_charged(depth: u8, interlaced: bool) {
    let canvas = mixdog_imaging::validate::CANVAS_PIXEL_LIMIT as u32;
    for rows in [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 16, 128] {
        let name = format!("{}x{rows} at {depth} bits{}", canvas / rows, if interlaced { ", interlaced" } else { "" });
        let bytes = blank_png_laced(canvas / rows, rows, 4, depth, interlaced);
        let budget = WORKER_BYTES - bytes.len() as u64;
        let charged = charge_of(&bytes);
        let (answer, grown) = peak_during(|| mixdog_imaging::encode_attachment_thumbnail(&bytes, 320, 82));
        eprintln!("{name}: charged {charged} of {budget}, {}", if answer.is_ok() { "decoded" } else { "refused" });
        match answer {
            Ok(_) => assert!(grown as u64 <= budget, "{name}: {grown} bytes held"),
            Err(error) => {
                assert_eq!(error.sentence(), mixdog_imaging::error::PIXEL_LIMIT, "{name}");
                assert!(charged > budget, "{name}: refused at {charged} charged of {budget}");
                assert!(grown < 1 << 20, "{name}: {grown} bytes allocated before the refusal");
            }
        }
    }
}

#[test]
fn every_8_bit_png_geometry_near_the_canvas_limit_holds_no_more_than_it_is_charged() {
    png_geometries_near_the_canvas_limit_hold_no_more_than_they_are_charged(8, false);
}

#[test]
fn every_16_bit_png_geometry_near_the_canvas_limit_holds_no_more_than_it_is_charged() {
    png_geometries_near_the_canvas_limit_hold_no_more_than_they_are_charged(16, false);
}

#[test]
fn every_interlaced_8_bit_png_geometry_near_the_canvas_limit_holds_no_more_than_it_is_charged() {
    png_geometries_near_the_canvas_limit_hold_no_more_than_they_are_charged(8, true);
}

#[test]
fn every_interlaced_16_bit_png_geometry_near_the_canvas_limit_holds_no_more_than_it_is_charged() {
    png_geometries_near_the_canvas_limit_hold_no_more_than_they_are_charged(16, true);
}

#[test]
fn a_png_profile_is_used_only_when_its_stream_ends_at_its_declared_length_with_its_checksum() {
    use std::io::Write;
    let zlib = |data: &[u8]| {
        let mut zlib = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
        zlib.write_all(data).unwrap();
        zlib.finish().unwrap()
    };
    let profile = linear_srgb_profile();
    let whole = zlib(&profile);
    let mut wrong_checksum = whole.clone();
    *wrong_checksum.last_mut().unwrap() ^= 1;
    let cases = [
        ("whole", whole.clone(), true),
        // The profile, then 9 MiB more of inflated data: beyond the declared length and beyond the limit.
        ("longer than it declares", zlib(&[&profile[..], &vec![0; 9 << 20]].concat()), false),
        ("without its checksum", whole[..whole.len() - 4].to_vec(), false),
        ("with a wrong checksum", wrong_checksum, false),
    ];
    let grey = png(&solid(16, 8, [128, 128, 128]));
    for (name, stream, used) in cases {
        let bytes = png_with(&grey, &png_chunk(b"iCCP", &[&b"icc\0\0"[..], &stream].concat()));
        let decoded = decode(&bytes, DECODE_PIXEL_LIMIT).unwrap_or_else(|error| panic!("{name}: {}", error.sentence()));
        // Light-linear 128/255 is 188 on the sRGB curve.
        let expected = if used { 188 } else { 128 };
        assert!(decoded.raster.data.iter().all(|value| value.abs_diff(expected) <= 8), "{name}: {:?}", &decoded.raster.data[..3]);
    }
}

/// An uncompressed little-endian RGB TIFF of `raster` whose directory gives `orientation` and, when there is one, `icc`.
fn tiff_of(raster: &Raster, orientation: u16, icc: Option<&[u8]>) -> Vec<u8> {
    let (pixels_at, icc_at) = (16u32, 16 + raster.data.len() as u32);
    let icc_bytes = icc.unwrap_or_default();
    let directory_at = (icc_at + icc_bytes.len() as u32).next_multiple_of(2);
    let short = |value: u16| [&value.to_le_bytes()[..], &[0, 0]].concat();
    let long = |value: u32| value.to_le_bytes().to_vec();
    let mut entries: Vec<(u16, u16, u32, Vec<u8>)> = vec![
        (256, 4, 1, long(raster.width)),
        (257, 4, 1, long(raster.height)),
        (258, 3, 3, long(8)),
        (259, 3, 1, short(1)),
        (262, 3, 1, short(2)),
        (273, 4, 1, long(pixels_at)),
        (274, 3, 1, short(orientation)),
        (277, 3, 1, short(3)),
        (278, 4, 1, long(raster.height)),
        (279, 4, 1, long(raster.data.len() as u32)),
        (284, 3, 1, short(1)),
    ];
    if icc.is_some() {
        entries.push((34675, 7, icc_bytes.len() as u32, long(icc_at)));
    }
    let mut out = [&b"II*\0"[..], &directory_at.to_le_bytes(), &[8, 0, 8, 0, 8, 0, 0, 0], &raster.data, icc_bytes].concat();
    out.resize(directory_at as usize, 0);
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    for (tag, kind, count, value) in entries {
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(&kind.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&value);
    }
    out.extend_from_slice(&[0; 4]);
    out
}

#[test]
fn a_tiff_profile_and_orientation_are_read_where_they_lie_and_the_profile_converted_only_where_it_fits() {
    let picture = rgb(16, 8, |x, y| [(x * 16) as u8, (y * 32) as u8, (200 - x * 8) as u8]);
    let icc = linear_srgb_profile();
    let tagged = tiff_of(&picture, 6, Some(&icc));
    let decoded = decode(&tagged, DECODE_PIXEL_LIMIT).unwrap_or_else(|error| panic!("{}", error.sentence()));
    assert_eq!((decoded.width, decoded.height, decoded.orientation), (16, 8, 6));
    assert!(decoded.raster.data == converted_by_the_parser(&picture.data, false, &icc), "{:?}", &decoded.raster.data[..3]);
    // A profile of 6 MiB, most of it a private tag: the decoder copied it out before anything was charged for it.
    let mut tags = linear_srgb_tags();
    tags.push((b"zzzz", vec![7; 6 << 20]));
    let large = tiff_of(&picture, 1, Some(&icc_profile(b"RGB ", &tags)));
    let charged = charge_of(&large);
    let (decoded, grown) = peak_during(|| mixdog_imaging::decode::decode_within(&large, DECODE_PIXEL_LIMIT, charged));
    assert_eq!(decoded.map(|decoded| decoded.raster.data).ok(), Some(picture.data.clone()), "no room to convert: the stored colours");
    assert!(grown as u64 <= charged, "{grown} bytes held for {charged} charged");
    let room = charged + mixdog_imaging::CONVERSION_BYTES;
    let (decoded, grown) = peak_during(|| mixdog_imaging::decode::decode_within(&large, DECODE_PIXEL_LIMIT, room));
    assert!(decoded.is_ok_and(|decoded| decoded.raster.data != picture.data), "room to convert: converted");
    assert!(grown as u64 <= room, "{grown} bytes held for {room} charged");
}

#[test]
fn a_png_of_very_wide_rows_is_decoded_within_the_budget_with_the_rows_its_reader_keeps() {
    // 4194304x4 RGBA of 16 bits: 16 Mi pixels, within the canvas limit, and 128 MiB of samples. The reader inflates its 32 MiB rows
    // into one buffer that grows by doubling to hold them all, as much again as the samples and more.
    let bytes = blank_png(4_194_304, 4, 4, 16);
    let (answer, grown) = peak_during(|| mixdog_imaging::encode_attachment_thumbnail(&bytes, 320, 82));
    assert_eq!(refusal(answer).as_deref(), Some(mixdog_imaging::error::PIXEL_LIMIT));
    assert!(grown < 1024 * 1024, "thumbnail: {grown} bytes allocated");
    let (verdict, grown) = peak_during(|| import(&bytes));
    assert_eq!(verdict.err(), Some(mixdog_imaging::validate::Reject::TooLarge));
    assert!(grown < 1024 * 1024, "import: {grown} bytes allocated");
    // One such row of 8 bits is decoded, its reader's buffer held to the row.
    let row = blank_png(4_194_304, 1, 4, 8);
    let (answer, grown) = peak_during(|| mixdog_imaging::encode_attachment_thumbnail(&row, 320, 82));
    assert_eq!(answer.map(|thumbnail| (thumbnail.width, thumbnail.height)).ok(), Some((320, 1)));
    assert!(grown as u64 >= 4_194_304 * 4 * 2 && grown as u64 <= WORKER_BYTES, "{grown} bytes held");
}

#[test]
fn a_thumbnail_counts_the_input_bytes_against_the_budget_as_import_does() {
    // A 4096x4096 RGBA picture of 16 bits (the canvas limit; 128 MiB of samples and their 8-bit copy) with enough of an unknown
    // chunk after its data that the file and the decode together are over the budget, though the decode alone is not.
    let picture = blank_png(4_096, 4_096, 4, 16);
    let charged = charge_of(&picture);
    assert!(charged < WORKER_BYTES, "{charged}");
    let padding = png_chunk(b"zzZz", &vec![0; (WORKER_BYTES - charged + (1 << 20)) as usize]);
    let bytes = [&picture[..picture.len() - 12], &padding, &picture[picture.len() - 12..]].concat();
    drop(picture);
    assert!(!mixdog_imaging::attachment_thumbnail_admitted(&bytes), "the fallback admission takes it");
    let (answer, grown) = peak_during(|| mixdog_imaging::encode_attachment_thumbnail(&bytes, 320, 82));
    assert_eq!(refusal(answer).as_deref(), Some(mixdog_imaging::error::PIXEL_LIMIT));
    assert!(grown < 1 << 20, "thumbnail: {grown} bytes allocated");
    assert_eq!(import(&bytes).err(), Some(mixdog_imaging::validate::Reject::TooLarge));
}

/// Harness control: proves `CountingHeap::realloc` counts the new block before releasing the old one; single-shot decode allocations do not exercise `realloc`.
#[test]
fn the_counting_heap_sees_a_block_that_moves_beside_the_block_it_replaces() {
    let mut block: Vec<u8> = Vec::with_capacity(1 << 20);
    let ((), grown) = peak_during(|| block.reserve_exact(2 << 20));
    assert!(block.capacity() >= 2 << 20);
    // The old megabyte is still counted while the new two are allocated.
    assert!(grown >= 2 << 20, "{grown} bytes counted");
}

#[test]
fn a_png_exif_block_is_read_where_it_lies_whatever_its_size() {
    // A 16x8 picture behind an eXIf of 56 MiB with a right checksum: its orientation is read from the file's own bytes, and nothing
    // of it is copied.
    let mut exif = exif_orientation(6);
    exif.resize(56 << 20, 0);
    let bytes = png_with(&png(&solid(16, 8, [128, 128, 128])), &png_chunk(b"eXIf", &exif));
    drop(exif);
    let (verdict, grown) = peak_during(|| import(&bytes));
    assert_eq!(verdict.map(|verdict| (verdict.width, verdict.height)).ok(), Some((16, 8)));
    assert!(grown < 1 << 20, "import: {grown} bytes allocated");
    let (thumbnail, grown) = peak_during(|| mixdog_imaging::encode_attachment_thumbnail(&bytes, 320, 82));
    let thumbnail = thumbnail.unwrap_or_else(|error| panic!("{}", error.sentence()));
    assert_eq!((thumbnail.width, thumbnail.height), (8, 16), "turned upright");
    assert!(grown < 1 << 20, "thumbnail: {grown} bytes allocated");
}

#[test]
fn an_import_with_almost_no_budget_left_is_refused_before_a_png_reader_opens() {
    use mixdog_image_egress::admission::{Cancel, global};
    use mixdog_imaging::os_heic::fakes::NoDecoder;
    use mixdog_imaging::validate::{Reject, validate_held};
    // A picture behind an EXIF block of 60 KiB, imported with every budget from 8 KiB to 1 MiB left: whatever is left, no more is
    // allocated, and the picture is imported once its reader, its rows and its pixels fit.
    let mut exif = exif_orientation(6);
    exif.resize(60 << 10, 0);
    let bytes = png_with(&png(&solid(16, 8, [1, 2, 3])), &png_chunk(b"eXIf", &exif));
    let mut imported = None;
    for budget in (1..=128u64).map(|step| step << 13) {
        let held = WORKER_BYTES - bytes.len() as u64 - budget;
        let (verdict, grown) = peak_during(|| validate_held(&bytes, held, global(), &Cancel::default(), &NoDecoder));
        assert!(grown as u64 <= budget, "{grown} bytes allocated for {budget} left");
        match verdict {
            Ok(verdict) => {
                assert_eq!((verdict.width, verdict.height), (16, 8));
                imported.get_or_insert(budget);
            }
            Err(reject) => assert!(reject == Reject::TooLarge && imported.is_none(), "{reject:?} with {budget} left"),
        }
    }
    assert!(imported.is_some_and(|budget| budget <= 512 << 10), "imported from {imported:?} left");
}

#[test]
fn an_apng_of_two_thousand_frames_within_the_caps_is_imported_holding_one_frame_at_a_time() {
    // 2000 frames (the most there may be) of 512 KiB, 256 Mi pixels in all (within the cumulative cap): the reader takes every frame's
    // row out of an allowance it never gives back, 256 KiB a frame at 65536 pixels wide.
    for (width, height) in [(32768, 4), (65536, 2)] {
        let bytes = apng(width, height, 2000);
        let budget = WORKER_BYTES - bytes.len() as u64;
        let (verdict, grown) = peak_during(|| import(&bytes));
        let verdict = verdict.unwrap_or_else(|reject| panic!("{width}x{height}: {reject:?}"));
        assert_eq!((verdict.width, verdict.height, verdict.frames), (width, height, 2000));
        assert!(grown < 16 << 20 && grown as u64 <= budget, "{width}x{height}: {grown} bytes held for {budget}");
    }
}

#[test]
fn a_png_profile_declaring_more_than_the_limit_is_never_inflated() {
    // A 4096x4096 RGBA picture with 70 MiB of profile (its size, then zeros) from 70 kilobytes: inflated beside the picture into a
    // buffer grown as it fills, the profile was held twice over beside the picture.
    let mut profile = vec![0u8; 70 << 20];
    profile[..4].copy_from_slice(&(70u32 << 20).to_be_bytes());
    let bytes = png_with_profile(&blank_png(4096, 4096, 4, 8), &profile);
    drop(profile);
    assert!(bytes.len() < 1 << 20, "{} bytes", bytes.len());
    let (thumbnail, grown) = peak_during(|| mixdog_imaging::encode_attachment_thumbnail(&bytes, 320, 82));
    assert_eq!(thumbnail.map(|thumbnail| (thumbnail.width, thumbnail.height)).ok(), Some((320, 320)));
    assert!(grown as u64 <= WORKER_BYTES, "thumbnail: {grown} bytes held");
    let budget = WORKER_BYTES - bytes.len() as u64;
    let (verdict, grown) = peak_during(|| import(&bytes));
    assert_eq!(verdict.map(|verdict| (verdict.width, verdict.height)).ok(), Some((4096, 4096)));
    assert!(grown as u64 <= budget, "import: {grown} bytes held for {budget}");
}

#[test]
fn a_profile_whose_descriptions_share_one_long_string_is_converted_without_reading_them() {
    // 512 records naming one string of 512 Ki UTF-16 units: a profile of a megabyte that its parser reads into 256 MiB of strings.
    let mut tags = linear_srgb_tags();
    tags.push((b"desc", shared_description(512, 512 << 10)));
    let icc = icc_profile(b"RGB ", &tags);
    let grey = solid(16, 8, [128, 128, 128]);
    let mut pixels = grey.data.clone();
    let ((), grown) = peak_during(|| mixdog_imaging::rgb_to_srgb(&mut pixels, false, &icc));
    // Light-linear 128/255 is 188 on the sRGB curve.
    assert!(pixels.iter().all(|value| value.abs_diff(188) <= 8), "{:?}", &pixels[..3]);
    let charge = mixdog_imaging::CONVERSION_BYTES + (256 << 10);
    assert!(grown as u64 <= charge, "{grown} bytes held for {charge} charged");
    // Import and the thumbnail reach the same conversion.
    let bytes = png_with_profile(&png(&grey), &icc);
    let budget = WORKER_BYTES - bytes.len() as u64;
    let (verdict, grown) = peak_during(|| import(&bytes));
    verdict.expect("imported");
    assert!(grown as u64 <= budget, "import: {grown} bytes held for {budget}");
    let (thumbnail, grown) = peak_during(|| mixdog_imaging::encode_attachment_thumbnail(&bytes, 320, 82));
    let thumbnail = thumbnail.unwrap_or_else(|error| panic!("{}", error.sentence()));
    assert!(grown as u64 <= WORKER_BYTES, "thumbnail: {grown} bytes held");
    let converted = image::load_from_memory(&thumbnail.data).unwrap().to_rgb8();
    assert!(converted.pixels().all(|pixel| pixel.0.iter().all(|v| v.abs_diff(188) <= 10)), "{:?}", converted.get_pixel(0, 0));
}

#[test]
fn a_profile_at_the_conversion_limits_is_converted_within_its_charge_and_one_beyond_them_is_not_read() {
    let charge = mixdog_imaging::CONVERSION_BYTES + (256 << 10);
    let limit = mixdog_imaging::CONVERSION_TAGS_LIMIT;
    // Beside the table, the profile's colorants, white point and curves: 116 bytes.
    let ((within, within_table), (beyond, beyond_table)) = (rgb_table_profile(88), rgb_table_profile(89));
    assert!(within_table + 116 <= limit && beyond_table > limit, "{within_table} and {beyond_table} against {limit}");
    let picture = rgb(64, 64, |x, y| [(x * 4) as u8, (y * 4) as u8, 90]);
    for (name, icc, read) in [("at the limit", within, true), ("beyond it", beyond, false)] {
        let mut pixels = picture.data.clone();
        let ((), grown) = peak_during(|| mixdog_imaging::rgb_to_srgb(&mut pixels, false, &icc));
        assert_eq!(pixels != picture.data, read, "{name}");
        assert!(grown as u64 <= charge, "{name}: {grown} bytes held for {charge} charged");
    }
    // A CMYK JPEG whose press profile's table is at the limit: its converter is made before the inks are decoded.
    let press = icc_profile(b"CMYK", &[(b"A2B0", lut8(4, 28, [180, 120, 60]))]);
    assert!(press.len() <= limit, "{} bytes", press.len());
    let inks = dct_jpeg(64, 64, &[0x11; 4], false);
    let stored = decode(&inks, DECODE_PIXEL_LIMIT).expect("the inks decode");
    let tagged = with_jpeg_profile(&inks, &press);
    let (decoded, grown) = peak_during(|| mixdog_imaging::decode::decode_within(&tagged, DECODE_PIXEL_LIMIT, WORKER_BYTES));
    let decoded = decoded.unwrap_or_else(|error| panic!("{}", error.sentence()));
    assert_ne!(decoded.raster.data, stored.raster.data, "the press profile is used");
    assert!(grown as u64 <= charge + (1 << 20), "{grown} bytes held for {charge} charged");
}

/// `jpeg` with `icc` in APP2 segments after its start of image, as many as its size takes.
fn with_jpeg_profile(jpeg: &[u8], icc: &[u8]) -> Vec<u8> {
    let pieces: Vec<&[u8]> = icc.chunks(65_519).collect();
    let mut out = jpeg[..2].to_vec();
    for (index, piece) in pieces.iter().enumerate() {
        let segment = [&b"ICC_PROFILE\0"[..], &[index as u8 + 1, pieces.len() as u8], piece].concat();
        out.extend_from_slice(&[0xFF, 0xE2]);
        out.extend_from_slice(&((segment.len() + 2) as u16).to_be_bytes());
        out.extend_from_slice(&segment);
    }
    out.extend_from_slice(&jpeg[2..]);
    out
}

/// `pixels` taken to sRGB by the profile parser itself, reading the whole of `icc`.
fn converted_by_the_parser(pixels: &[u8], has_alpha: bool, icc: &[u8]) -> Vec<u8> {
    let layout = if has_alpha { moxcms::Layout::Rgba } else { moxcms::Layout::Rgb };
    let profile = moxcms::ColorProfile::new_from_slice(icc).expect("the parser reads the profile");
    let transform = profile.create_transform_8bit(layout, &moxcms::ColorProfile::new_srgb(), layout, moxcms::TransformOptions::default()).expect("a transform");
    let mut converted = vec![0; pixels.len()];
    moxcms::TransformExecutor::transform(transform.as_ref(), pixels, &mut converted).expect("converted");
    converted
}

#[test]
fn ordinary_profiles_and_orientations_reach_the_picture_as_the_parser_reads_them() {
    let encoded = |profile: moxcms::ColorProfile| profile.encode().expect("the profile encodes");
    // A profile of a megabyte, most of it a private tag no conversion reads.
    let mut camera = linear_srgb_tags();
    camera.push((b"zzzz", vec![7; 1 << 20]));
    let profiles = [
        ("sRGB", encoded(moxcms::ColorProfile::new_srgb())),
        ("Display P3", encoded(moxcms::ColorProfile::new_display_p3())),
        ("Adobe RGB", encoded(moxcms::ColorProfile::new_adobe_rgb())),
        ("ProPhoto RGB", encoded(moxcms::ColorProfile::new_pro_photo_rgb())),
        ("BT.2020", encoded(moxcms::ColorProfile::new_bt2020())),
        ("linear sRGB", linear_srgb_profile()),
        ("a megabyte with a private tag", icc_profile(b"RGB ", &camera)),
        ("a display profile with a table", rgb_table_profile(33).0),
    ];
    let picture = rgb(16, 8, |x, y| [(x * 16) as u8, (y * 32) as u8, (200 - x * 8) as u8]);
    let rgba = image::RgbaImage::from_fn(16, 8, |x, y| {
        let at = ((y * 16 + x) * 3) as usize;
        image::Rgba([picture.data[at], picture.data[at + 1], picture.data[at + 2], 255])
    });
    let jpeg = encode_jpeg(&picture, 90, 0);
    for (name, icc) in &profiles {
        let containers = [
            ("png", png(&picture), png_with(&png_with_profile(&png(&picture), icc), &png_chunk(b"eXIf", &exif_orientation(6)))),
            ("jpeg", jpeg.clone(), oriented(&with_jpeg_profile(&jpeg, icc), 6)),
            (
                "webp",
                webp_file(&[vp8x(0x10, 16, 8), lossless_chunk(&rgba)]),
                webp_file(&[vp8x(0x20 | 0x08 | 0x10, 16, 8), webp_chunk(b"ICCP", icc), lossless_chunk(&rgba), webp_chunk(b"EXIF", &exif_orientation(6))]),
            ),
        ];
        for (container, plain, tagged) in containers {
            let stored = decode(&plain, DECODE_PIXEL_LIMIT).unwrap_or_else(|error| panic!("{name} {container}: {}", error.sentence()));
            let decoded = decode(&tagged, DECODE_PIXEL_LIMIT).unwrap_or_else(|error| panic!("{name} {container}: {}", error.sentence()));
            assert_eq!((decoded.orientation, decoded.raster.has_alpha), (6, stored.raster.has_alpha), "{name} {container}");
            let expected = converted_by_the_parser(&stored.raster.data, stored.raster.has_alpha, icc);
            assert!(decoded.raster.data == expected, "{name} {container}: {:?} for {:?}", &decoded.raster.data[..4], &expected[..4]);
            let thumbnail =
                mixdog_imaging::encode_attachment_thumbnail(&tagged, 32, 90).unwrap_or_else(|error| panic!("{name} {container}: {}", error.sentence()));
            assert_eq!((thumbnail.width, thumbnail.height), (8, 16), "{name} {container}: turned upright");
        }
    }
}

#[test]
fn a_very_wide_picture_is_resampled_within_the_budget() {
    // 16777216x1 RGB, 48 MiB of pixels, shrunk 52429 times to 320x1: each output pixel reads 314573 input pixels.
    let bytes = blank_png(16_777_216, 1, 3, 8);
    let (answer, grown) = peak_during(|| mixdog_imaging::encode_attachment_thumbnail(&bytes, 320, 82));
    assert_eq!(answer.map(|thumbnail| (thumbnail.width, thumbnail.height)).ok(), Some((320, 1)));
    assert!(grown as u64 <= WORKER_BYTES, "thumbnail: {grown} bytes held");
    let budget = WORKER_BYTES - bytes.len() as u64;
    let (verdict, grown) = peak_during(|| import(&bytes));
    let (kind, rendition) = verdict.expect("imported").rendition.expect("a rendition");
    assert_eq!(
        (kind, decode(&rendition, DECODE_PIXEL_LIMIT).map(|fitted| (fitted.width, fitted.height)).ok()),
        (mixdog_image_egress::ImageKind::Png, Some((1568, 1)))
    );
    assert!(grown as u64 <= budget, "import: {grown} bytes held for {budget}");
}

#[test]
fn a_large_photograph_is_fitted_for_import_within_the_budget() {
    // 8192x8192 4:2:0: 192 MiB of RGB. Fitting it inside 1568x1568 in two passes held 1568x8192 floats between them (147 MiB).
    let bytes = dct_jpeg(8192, 8192, &YCC_420, false);
    let budget = WORKER_BYTES - bytes.len() as u64;
    let (verdict, grown) = peak_during(|| import(&bytes));
    let (kind, rendition) = verdict.expect("imported").rendition.expect("a rendition");
    assert_eq!(
        (kind, decode(&rendition, DECODE_PIXEL_LIMIT).map(|fitted| (fitted.width, fitted.height)).ok()),
        (mixdog_image_egress::ImageKind::Jpeg, Some((1568, 1568)))
    );
    assert!(grown as u64 >= 8192 * 8192 * 3 && grown as u64 <= budget, "{grown} bytes held for {budget}");
}

#[test]
fn a_thumbnail_is_turned_upright_by_its_orientation_within_the_budget() {
    // Stored on its side: the left half red, the right half blue. Orientation 6 turns it a quarter clockwise, the red to the top.
    let stored = rgb(64, 32, |x, _| if x < 32 { [220, 20, 20] } else { [20, 20, 220] });
    let thumbnail = mixdog_imaging::encode_attachment_thumbnail(&jpeg_with_orientation(&stored, 6), 32, 90).expect("a thumbnail");
    assert_eq!((thumbnail.width, thumbnail.height), (16, 32));
    let upright = decode(&thumbnail.data, DECODE_PIXEL_LIMIT).unwrap().raster.to_rgba();
    let (top, bottom) = (pixel(&upright, 16, 8, 4), pixel(&upright, 16, 8, 28));
    assert!(top[0] > 150 && top[2] < 100, "top: {top:?}");
    assert!(bottom[2] > 150 && bottom[0] < 100, "bottom: {bottom:?}");
    // A 50-megapixel photograph on its side: turning it whole would hold it twice (288 MiB); the thumbnail is turned instead.
    let photograph = oriented(&dct_jpeg(8192, 6144, &YCC_420, false), 6);
    let (thumbnail, grown) = peak_during(|| mixdog_imaging::encode_attachment_thumbnail(&photograph, 320, 82));
    assert_eq!(thumbnail.map(|thumbnail| (thumbnail.width, thumbnail.height)).ok(), Some((240, 320)));
    assert!(grown as u64 <= WORKER_BYTES, "{grown} bytes held");
}
