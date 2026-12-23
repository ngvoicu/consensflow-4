//! Turns the browser's page capture into a PNG small enough for an agent and for one wire frame.

use std::io::{BufRead, Seek};

use base64::Engine as _;
use cf_proto::{DesktopImage, DesktopImageMime, DESKTOP_IMAGE_MAX_EDGE, DESKTOP_IMAGE_MAX_RAW_BYTES};

/// Colour bits kept per channel, tried in turn at each size. Text stays readable with few colours
/// but not when it is shrunk, so colours go first.
const COLOUR_BITS: [u32; 4] = [8, 5, 4, 3];
/// Smallest longer edge worth showing.
const MIN_EDGE: usize = 200;
const CHANNELS: usize = 3;

/// An opaque RGB picture, 8 bits per channel.
struct Picture {
    width: usize,
    height: usize,
    rgb: Vec<u8>,
}

/// Reads the page capture in `png` and re-encodes it within the image limits. Rows are shrunk as
/// they are read, so a very long page never sits in memory whole.
pub(super) fn bounded_image(png: impl BufRead + Seek) -> Result<DesktopImage, String> {
    let mut picture = read_shrunk(png, usize::from(DESKTOP_IMAGE_MAX_EDGE))?;
    loop {
        for bits in COLOUR_BITS {
            let bytes = encode(&picture, bits)?;
            if bytes.len() <= DESKTOP_IMAGE_MAX_RAW_BYTES {
                return Ok(DesktopImage {
                    mime_type: DesktopImageMime::ImagePng,
                    data_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
                });
            }
        }
        let edge = picture.width.max(picture.height) * 3 / 4;
        if edge < MIN_EDGE {
            return Err("the page picture is too detailed to fit the image limit".to_owned());
        }
        let mut smaller = Shrink::to_edge(picture.width, picture.height, edge);
        picture.rgb.chunks_exact(picture.width * CHANNELS).for_each(|row| smaller.add_row(row, CHANNELS));
        picture = smaller.finish();
    }
}

fn read_shrunk(png: impl BufRead + Seek, max_edge: usize) -> Result<Picture, String> {
    let unreadable = |_| "the page picture could not be read".to_owned();
    let mut reader = png::Decoder::new(png).read_info().map_err(unreadable)?;
    let info = reader.info();
    let samples = match (info.color_type, info.bit_depth) {
        (png::ColorType::Rgb, png::BitDepth::Eight) => 3,
        (png::ColorType::Rgba, png::BitDepth::Eight) => 4,
        _ => return Err("the page picture has an unexpected colour format".to_owned()),
    };
    let mut shrink = Shrink::to_edge(info.width as usize, info.height as usize, max_edge);
    while let Some(row) = reader.next_row().map_err(unreadable)? {
        shrink.add_row(row.data(), samples);
    }
    Ok(shrink.finish())
}

fn encode(picture: &Picture, bits: u32) -> Result<Vec<u8>, String> {
    let failed = |_| "the page picture could not be encoded".to_owned();
    let top = (1_u32 << bits) - 1;
    let reduced: Vec<u8> = picture
        .rgb
        .iter()
        .map(|&value| {
            let level = (u32::from(value) * top + 127) / 255;
            (level * 255 / top) as u8
        })
        .collect();
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, picture.width as u32, picture.height as u32);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(failed)?;
    writer.write_image_data(&reduced).map_err(failed)?;
    writer.finish().map_err(failed)?;
    Ok(bytes)
}

/// Averages rows of a picture down to a smaller one, weighing each pixel by the area it covers.
struct Shrink {
    from: (usize, usize),
    to: (usize, usize),
    rows_read: usize,
    sums: Vec<f32>,
}

impl Shrink {
    /// Keeps the proportions, with the longer edge at most `max_edge`.
    fn to_edge(width: usize, height: usize, max_edge: usize) -> Self {
        let longer = width.max(height);
        let fit = |edge: usize| if longer <= max_edge { edge } else { (edge * max_edge / longer).max(1) };
        let to = (fit(width), fit(height));
        Self { from: (width, height), to, rows_read: 0, sums: vec![0.0; to.0 * to.1 * CHANNELS] }
    }

    fn add_row(&mut self, row: &[u8], samples: usize) {
        for (y, row_share) in shares(self.rows_read, self.from.1, self.to.1) {
            for (x, pixel) in row.chunks_exact(samples).take(self.from.0).enumerate() {
                for (to_x, share) in shares(x, self.from.0, self.to.0) {
                    let at = (y * self.to.0 + to_x) * CHANNELS;
                    for (sum, value) in self.sums[at..at + CHANNELS].iter_mut().zip(pixel) {
                        *sum += f32::from(*value) * share * row_share;
                    }
                }
            }
        }
        self.rows_read += 1;
    }

    fn finish(self) -> Picture {
        let rgb = self.sums.iter().map(|sum| sum.round() as u8).collect();
        Picture { width: self.to.0, height: self.to.1, rgb }
    }
}

/// Which of `to` equal steps source step `index` of `from` falls in, and how much of each it fills.
/// With `to <= from` that is one step or two neighbours.
fn shares(index: usize, from: usize, to: usize) -> impl Iterator<Item = (usize, f32)> {
    let (start, end) = (index * to, (index + 1) * to);
    let first = start / from;
    let split = ((first + 1) * from).min(end);
    [(first, split - start), (first + 1, end - split)]
        .into_iter()
        .filter(|(_, part)| *part > 0)
        .map(move |(step, part)| (step, part as f32 / from as f32))
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    fn png_of(width: usize, height: usize, pixel: impl Fn(usize, usize) -> [u8; 3]) -> Vec<u8> {
        let rgb = (0..height).flat_map(|y| (0..width).map(move |x| (x, y))).flat_map(|(x, y)| pixel(x, y)).collect();
        encode(&Picture { width, height, rgb }, 8).unwrap()
    }

    fn shown(png: Vec<u8>) -> Picture {
        let image = bounded_image(Cursor::new(png)).unwrap();
        let bytes = base64::engine::general_purpose::STANDARD.decode(image.data_base64).unwrap();
        assert!(bytes.len() <= DESKTOP_IMAGE_MAX_RAW_BYTES);
        read_shrunk(Cursor::new(bytes), usize::MAX).unwrap()
    }

    #[test]
    fn a_small_page_keeps_its_size_and_colours() {
        let page = |x: usize, _: usize| if x < 640 { [12, 34, 56] } else { [250, 251, 252] };
        let picture = shown(png_of(1280, 800, page));
        assert_eq!((picture.width, picture.height), (1280, 800));
        assert_eq!(picture.rgb[..3], [12, 34, 56]);
        assert_eq!(picture.rgb[picture.rgb.len() - 3..], [250, 251, 252]);
    }

    #[test]
    fn a_long_page_is_shrunk_to_the_edge_limit_by_averaging() {
        let picture = shown(png_of(640, 2560, |_, y| if y % 2 == 0 { [0; 3] } else { [200; 3] }));
        assert_eq!((picture.width, picture.height), (400, 1600));
        assert!(picture.rgb.iter().all(|value| (75..=125).contains(value)));
    }

    #[test]
    fn a_page_too_detailed_for_the_limit_loses_colours_and_then_size() {
        let noise = |x: usize, y: usize| {
            let mixed = (x as u32).wrapping_mul(73_856_093) ^ (y as u32).wrapping_mul(19_349_663);
            mixed.wrapping_mul(2_654_435_761).to_le_bytes()[1..].try_into().unwrap()
        };
        let picture = shown(png_of(800, 600, noise));
        assert!(picture.width >= MIN_EDGE && picture.width < 800);
    }

    #[test]
    fn what_is_not_a_picture_is_refused() {
        assert!(bounded_image(Cursor::new(b"not a png".to_vec())).is_err());
        let mut cut = png_of(64, 64, |x, y| [x as u8, y as u8, 0]);
        cut.truncate(cut.len() / 2);
        assert!(bounded_image(Cursor::new(cut)).is_err());
    }
}
