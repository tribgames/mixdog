//! `stats()`: per-band minimum, maximum, sum, sum of squares, mean and standard deviation of the pixels as stored (no
//! alpha premultiplication), and where the first minimum and maximum are. The standard deviation is the one libvips
//! gives: the sample deviation, `sqrt((sum of squares - sum^2 / n) / (n - 1))`.

use crate::image::Image;

/// One band of `sharp(...).stats().channels`.
#[derive(Clone, PartialEq, Debug)]
pub struct ChannelStats {
    pub min: u8,
    pub max: u8,
    pub sum: f64,
    pub squares_sum: f64,
    pub mean: f64,
    pub stdev: f64,
    pub min_x: u32,
    pub min_y: u32,
    pub max_x: u32,
    pub max_y: u32,
}

/// The statistics of every band of `image`, in band order (grey, then alpha; or red, green, blue, then alpha).
pub fn stats(image: &Image) -> Vec<ChannelStats> {
    let bands: Vec<usize> = match image.channels() {
        1 => vec![0],
        2 => vec![0, 3],
        3 => vec![0, 1, 2],
        _ => vec![0, 1, 2, 3],
    };
    let width = image.width() as usize;
    let count = (width * image.height() as usize) as f64;
    bands
        .into_iter()
        .map(|band| {
            let (mut min, mut max) = (255u8, 0u8);
            let (mut min_at, mut max_at) = (0usize, 0usize);
            let (mut sum, mut squares) = (0f64, 0f64);
            for (i, pixel) in image.rgba().chunks_exact(4).enumerate() {
                let value = pixel[band];
                if value < min {
                    min = value;
                    min_at = i;
                }
                if value > max {
                    max = value;
                    max_at = i;
                }
                sum += f64::from(value);
                squares += f64::from(value) * f64::from(value);
            }
            let mean = sum / count;
            let stdev = if count > 1.0 { ((squares - sum * sum / count).max(0.0) / (count - 1.0)).sqrt() } else { 0.0 };
            ChannelStats {
                min,
                max,
                sum,
                squares_sum: squares,
                mean,
                stdev,
                min_x: (min_at % width) as u32,
                min_y: (min_at / width) as u32,
                max_x: (max_at % width) as u32,
                max_y: (max_at / width) as u32,
            }
        })
        .collect()
}
