//! What the raster crate does for a caller: the 2D canvas, SVG rasterisation, the image operations and compositing.

use mixdog_raster::Image;
use mixdog_raster::canvas::Canvas;
use mixdog_raster::ops::{self, Fit, Kernel, Position, ResizeOptions};
use mixdog_raster::svg::{self, SvgFonts};

fn at(image: &Image, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * image.width() + x) * 4) as usize;
    let p = image.rgba();
    [p[i], p[i + 1], p[i + 2], p[i + 3]]
}

fn canvas(width: u32, height: u32) -> Canvas {
    Canvas::new(width, height).unwrap()
}

fn solid(width: u32, height: u32, colour: [u8; 4]) -> Image {
    Image::create(width, height, 4, colour).unwrap()
}

// ---- canvas ----

#[test]
fn a_filled_rectangle_has_the_exact_colour_inside_and_nothing_outside() {
    let mut c = canvas(10, 10);
    assert!(c.set_fill_color("#ff8000"));
    c.fill_rect(2.0, 3.0, 4.0, 2.0);
    let image = c.to_image().unwrap();
    for y in 0..10 {
        for x in 0..10 {
            let inside = (2..6).contains(&x) && (3..5).contains(&y);
            let want = if inside { [255, 128, 0, 255] } else { [0, 0, 0, 0] };
            assert_eq!(at(&image, x, y), want, "pixel {x},{y}");
        }
    }
}

#[test]
fn transforms_move_and_scale_what_is_drawn() {
    let mut c = canvas(20, 20);
    c.set_fill_color("#ff0000");
    c.translate(10.0, 4.0);
    c.scale(2.0, 3.0);
    c.fill_rect(0.0, 0.0, 3.0, 2.0); // x 10..16, y 4..10
    let image = c.to_image().unwrap();
    assert_eq!(at(&image, 10, 4), [255, 0, 0, 255]);
    assert_eq!(at(&image, 15, 9), [255, 0, 0, 255]);
    assert_eq!(at(&image, 9, 4)[3], 0);
    assert_eq!(at(&image, 16, 9)[3], 0);
    assert_eq!(at(&image, 15, 10)[3], 0);
}

// ---- SVG ----

const FONTS: fn() -> SvgFonts = SvgFonts::none;

#[test]
fn an_svg_rect_is_rasterised_at_the_declared_size_with_exact_colour() {
    let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10"><rect x="0" y="0" width="10" height="10" fill="#00ff00"/></svg>"##;
    let image = svg::rasterize(&FONTS(), svg, 72.0).unwrap();
    assert_eq!((image.width(), image.height()), (20, 10));
    assert_eq!(at(&image, 4, 5), [0, 255, 0, 255]);
    assert_eq!(at(&image, 15, 5)[3], 0);
    let meta = svg::metadata(&FONTS(), svg, 72.0).unwrap();
    assert_eq!((meta.width, meta.height), (20, 10));
}

#[test]
fn a_broken_svg_is_an_error_not_a_blank_image() {
    assert!(svg::rasterize(&FONTS(), b"<svg xmlns=\"http://www.w3.org/2000/svg\"><rect", 72.0).is_err());
    assert!(svg::rasterize(&FONTS(), b"not markup", 72.0).is_err());
}

// ---- image operations ----

#[test]
fn contain_pads_with_the_background_and_cover_crops_by_position() {
    let source = Image::from_raw(2, 1, 3, &[255, 0, 0, 0, 0, 255]).unwrap();
    let padded = ops::resize(
        &source,
        &ResizeOptions {
            width: Some(2),
            height: Some(4),
            fit: Fit::Contain,
            kernel: Kernel::Nearest,
            background: [0, 255, 0, 255],
            ..ResizeOptions::default()
        },
    )
    .unwrap();
    assert_eq!(at(&padded, 0, 0), [0, 255, 0, 255]);
    assert_eq!(at(&padded, 0, 3), [0, 255, 0, 255]);
    // The 2 x 1 picture sits on one row of the 2 x 4 canvas; the other rows are background.
    let picture_rows: Vec<u32> = (0..4).filter(|y| at(&padded, 0, *y)[..3] == [255, 0, 0]).collect();
    assert_eq!(picture_rows.len(), 1);
    let row = picture_rows[0];
    assert_eq!(at(&padded, 1, row)[..3], [0, 0, 255]);

    let cropped = |position| {
        let o = ResizeOptions { width: Some(1), height: Some(1), fit: Fit::Cover, position, kernel: Kernel::Nearest, ..ResizeOptions::default() };
        at(&ops::resize(&source, &o).unwrap(), 0, 0)[..3].to_vec()
    };
    assert_eq!(cropped(Position::West), vec![255, 0, 0]);
    assert_eq!(cropped(Position::East), vec![0, 0, 255]);
}

#[test]
fn trim_cuts_a_uniform_border_and_reports_where_the_picture_starts() {
    let mut image = solid(12, 10, [255, 255, 255, 255]);
    let mut raw = image.to_raw();
    for y in 3..7 {
        for x in 4..9 {
            raw[((y * 12 + x) * 4) as usize..][..3].copy_from_slice(&[0, 0, 0]);
        }
    }
    image = Image::from_raw(12, 10, 4, &raw).unwrap();
    let trimmed = ops::trim(&image, 10.0).unwrap();
    assert_eq!((trimmed.left, trimmed.top), (4, 3));
    assert_eq!((trimmed.image.width(), trimmed.image.height()), (5, 4));
}

#[test]
fn a_gzip_svg_is_rasterised_and_a_gzip_bomb_or_a_too_deep_document_is_refused() {
    use std::io::Write;
    let gzip = |bytes: &[u8]| {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    };
    let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="6" height="4"><rect width="6" height="4" fill="#00ff00"/></svg>"##;
    let image = svg::rasterize(&FONTS(), &gzip(svg), 72.0).unwrap();
    assert_eq!((image.width(), image.height()), (6, 4));
    assert_eq!(at(&image, 3, 2), [0, 255, 0, 255]);
    let mut bomb = b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"1\" height=\"1\">".to_vec();
    bomb.resize(mixdog_imaging::svg_limits::DOCUMENT_BYTES + 4096, b' ');
    assert!(svg::rasterize(&FONTS(), &gzip(&bomb), 72.0).is_err(), "inflation stops at the document bound");
    let depth = mixdog_imaging::svg_limits::DEPTH + 50;
    let deep = format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"4\" height=\"4\">{}{}</svg>", "<g>".repeat(depth), "</g>".repeat(depth));
    assert!(svg::rasterize(&FONTS(), deep.as_bytes(), 72.0).is_err(), "nesting past the bound is refused");
}
