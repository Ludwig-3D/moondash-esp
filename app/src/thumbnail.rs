//! The picture a slicer put into a print file, shrunk while it is unpacked.

use crate::{
    camera::{Canvas, Source, Turn, fetch},
    discover, jpeg,
    settings::Endpoint,
};
use miniz_oxide::inflate::{
    TINFLStatus,
    core::{DecompressorOxide, decompress, inflate_flags::TINFL_FLAG_PARSE_ZLIB_HEADER},
};
use serde::Deserialize;
use slint::{Rgb8Pixel, SharedPixelBuffer};
use std::{
    net::ToSocketAddrs,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

const TIMEOUT: Duration = Duration::from_secs(5);
const RETRY_DELAY: Duration = Duration::from_secs(10);
const ATTEMPTS: u32 = 3;
const STACK_SIZE: usize = if cfg!(target_os = "espidf") {
    24 * 1024
} else {
    1024 * 1024
};
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
const JPEG: &[u8] = b"\xff\xd8\xff";
/// How far back compressed data may refer, which is also a power of two as needed.
const WINDOW: usize = 32 * 1024;

pub(crate) type Picture = SharedPixelBuffer<Rgb8Pixel>;

#[derive(Default)]
struct Inner {
    stop: AtomicBool,
    picture: Mutex<Option<Picture>>,
}

/// Loads a file's picture; dropping it stops that.
pub struct Thumbnail(Arc<Inner>);

impl Drop for Thumbnail {
    fn drop(&mut self) {
        self.0.stop.store(true, Ordering::Relaxed);
    }
}

impl Thumbnail {
    /// The picture fits into a square of `size` pixels on the given background.
    pub fn load(host: &str, file: &str, size: u32, background: [u8; 3]) -> Result<Self, String> {
        let endpoint = Endpoint::parse(host)?;
        let file = file.to_owned();
        let inner = Arc::new(Inner::default());
        thread::Builder::new()
            .name("thumbnail".into())
            .stack_size(STACK_SIZE)
            .spawn({
                let inner = inner.clone();
                move || inner.run(&endpoint, &file, size, background)
            })
            .map_err(|error| error.to_string())?;
        Ok(Self(inner))
    }

    /// The picture, once it has arrived.
    pub fn take(&self) -> Option<Picture> {
        self.0.picture.lock().ok()?.take()
    }
}

impl Inner {
    fn run(&self, endpoint: &Endpoint, file: &str, size: u32, background: [u8; 3]) {
        for attempt in 1..=ATTEMPTS {
            match load(endpoint, file, size, background) {
                Ok(picture) => {
                    log::info!("thumbnail: stack {}", crate::stack_left());
                    if let Ok(mut slot) = self.picture.lock() {
                        *slot = Some(picture);
                    }
                    return;
                }
                Err(error) => log::warn!("thumbnail, attempt {attempt}: {error}"),
            }
            let retry = Instant::now() + RETRY_DELAY;
            while Instant::now() < retry {
                if self.stop.load(Ordering::Relaxed) {
                    return;
                }
                thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

#[derive(Deserialize)]
struct Answer {
    result: Metadata,
}

#[derive(Deserialize)]
struct Metadata {
    #[serde(default)]
    thumbnails: Vec<Entry>,
}

/// One of the pictures in a print file.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(crate) struct Entry {
    width: u32,
    height: u32,
    relative_path: String,
}

impl Entry {
    pub(crate) fn new(width: u32, height: u32, relative_path: String) -> Self {
        Self {
            width,
            height,
            relative_path,
        }
    }
}

fn load(
    endpoint: &Endpoint,
    file: &str,
    size: u32,
    background: [u8; 3],
) -> Result<Picture, String> {
    let address = (endpoint.host.as_str(), endpoint.port)
        .to_socket_addrs()
        .ok()
        .and_then(|mut addresses| addresses.next())
        .ok_or("no address")?;
    let query = format!("server/files/metadata?filename={}", encode(file));
    let answer = discover::get(endpoint, address, &query, TIMEOUT).ok_or("no answer")?;
    let answer: Answer = serde_json::from_str(&answer.body).map_err(|error| error.to_string())?;
    let entry = choose(answer.result.thumbnails, size).ok_or("the file has none")?;
    picture(endpoint, file, &entry, size, background)
}

/// Loads one of a file's pictures, fitted into a square of `size` pixels.
pub(crate) fn picture(
    endpoint: &Endpoint,
    file: &str,
    entry: &Entry,
    size: u32,
    background: [u8; 3],
) -> Result<Picture, String> {
    // The path counts from the file's folder.
    let folder = file.rsplit_once('/').map_or("", |(folder, _)| folder);
    let path = format!("{folder}/{}", entry.relative_path);
    let source = Source {
        host: endpoint.host.clone(),
        port: endpoint.port,
        path: format!(
            "{}/server/files/gcodes/{}",
            endpoint.base_path(),
            encode(path.trim_start_matches('/'))
        ),
    };
    let mut data = Vec::new();
    fetch(&source, &[PNG, JPEG], &mut data).map_err(|error| error.to_string())?;
    if data.starts_with(JPEG) {
        let mut canvas = Canvas::new((size, size), Turn::default());
        jpeg::decode(&data, &mut canvas).map_err(|error| error.to_string())?;
        return Ok(canvas.finish());
    }
    decode_png(&data, size, background).map_err(Into::into)
}

/// The smallest one that is large enough, or else the largest.
pub(crate) fn choose(mut entries: Vec<Entry>, size: u32) -> Option<Entry> {
    entries.sort_by_key(|entry| entry.width.max(entry.height));
    let index = entries
        .iter()
        .position(|entry| entry.width.max(entry.height) >= size)
        .or(entries.len().checked_sub(1))?;
    Some(entries.swap_remove(index))
}

pub(crate) fn encode(path: &str) -> String {
    let mut text = String::new();
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~/".contains(&byte) {
            text.push(byte.into());
        } else {
            text += &format!("%{byte:02X}");
        }
    }
    text
}

/// Averages rows of a picture into a smaller one.
struct Shrink {
    width: usize,
    height: usize,
    out: (usize, usize),
    row: usize,
    /// Red, green and blue times opacity, opacity, and the number of pixels.
    sums: Vec<[u32; 5]>,
    background: [u8; 3],
    pixels: Vec<Rgb8Pixel>,
}

impl Shrink {
    fn new(width: usize, height: usize, size: usize, background: [u8; 3]) -> Self {
        let longest = width.max(height);
        let fit = |side: usize| {
            if longest <= size {
                side
            } else {
                (side * size / longest).max(1)
            }
        };
        let out = (fit(width), fit(height));
        Self {
            width,
            height,
            out,
            row: 0,
            sums: vec![[0; 5]; out.0],
            background,
            pixels: Vec::with_capacity(out.0 * out.1),
        }
    }

    fn add_row(&mut self, pixels: impl Iterator<Item = [u8; 4]>) {
        for (x, [red, green, blue, opacity]) in pixels.take(self.width).enumerate() {
            let sum = &mut self.sums[x * self.out.0 / self.width];
            let opacity = u32::from(opacity);
            for (sum, color) in sum.iter_mut().zip([red, green, blue]) {
                *sum += u32::from(color) * opacity;
            }
            sum[3] += opacity;
            sum[4] += 1;
        }
        let line = self.row * self.out.1 / self.height;
        self.row += 1;
        if self.row * self.out.1 / self.height == line {
            return;
        }
        for sum in &mut self.sums {
            let whole = (sum[4] * 255).max(1);
            let mix = |index: usize| {
                let behind = u32::from(self.background[index]) * (whole - sum[3]);
                ((sum[index] + behind) / whole) as u8
            };
            self.pixels.push(Rgb8Pixel::new(mix(0), mix(1), mix(2)));
            *sum = [0; 5];
        }
    }
}

/// Decodes the kind of PNG that slicers write: 8 bits per channel, not interlaced.
fn decode_png(data: &[u8], size: u32, background: [u8; 3]) -> Result<Picture, &'static str> {
    const DAMAGED: &str = "damaged PNG";
    let mut rest = data.strip_prefix(PNG).ok_or(DAMAGED)?;
    let mut palette: Vec<[u8; 4]> = Vec::new();
    let mut image: Option<Rows> = None;
    while let Some((length, after)) = rest.split_first_chunk::<4>() {
        let length = u32::from_be_bytes(*length) as usize;
        let (kind, after) = after.split_first_chunk::<4>().ok_or(DAMAGED)?;
        let chunk = after.get(..length).ok_or(DAMAGED)?;
        rest = after.get(length + 4..).ok_or(DAMAGED)?;
        match kind {
            b"IHDR" => image = Some(Rows::new(chunk, size as usize, background)?),
            b"PLTE" => {
                let (colors, _) = chunk.as_chunks::<3>();
                palette = colors.iter().map(|[r, g, b]| [*r, *g, *b, 255]).collect();
            }
            b"tRNS" => {
                for (color, opacity) in palette.iter_mut().zip(chunk) {
                    color[3] = *opacity;
                }
            }
            b"IDAT" => {
                if image.as_mut().ok_or(DAMAGED)?.unpack(chunk, &palette)? {
                    break;
                }
            }
            b"IEND" => break,
            _ => {}
        }
    }
    let shrink = image.ok_or(DAMAGED)?.shrink;
    let (width, height) = shrink.out;
    if shrink.pixels.len() != width * height {
        return Err(DAMAGED);
    }
    let mut picture = SharedPixelBuffer::new(width as u32, height as u32);
    picture.make_mut_slice().copy_from_slice(&shrink.pixels);
    Ok(picture)
}

/// Unpacks the compressed rows, with only two of them in memory.
struct Rows {
    channels: usize,
    has_palette: bool,
    inflate: Box<DecompressorOxide>,
    window: Vec<u8>,
    position: usize,
    /// Starts with the filter's number.
    current: Vec<u8>,
    filled: usize,
    previous: Vec<u8>,
    shrink: Shrink,
}

impl Rows {
    fn new(header: &[u8], size: usize, background: [u8; 3]) -> Result<Self, &'static str> {
        let [w0, w1, w2, w3, h0, h1, h2, h3, 8, color_type, 0, 0, 0] = *header else {
            return Err("unusual PNG");
        };
        let width = u32::from_be_bytes([w0, w1, w2, w3]) as usize;
        let height = u32::from_be_bytes([h0, h1, h2, h3]) as usize;
        if !(1..=2048).contains(&width) || !(1..=2048).contains(&height) {
            return Err("unusual PNG size");
        }
        let channels = match color_type {
            0 | 3 => 1,
            2 => 3,
            4 => 2,
            6 => 4,
            _ => return Err("unusual PNG"),
        };
        Ok(Self {
            channels,
            has_palette: color_type == 3,
            inflate: Box::default(),
            window: vec![0; WINDOW],
            position: 0,
            current: vec![0; 1 + width * channels],
            filled: 0,
            previous: vec![0; width * channels],
            shrink: Shrink::new(width, height, size, background),
        })
    }

    /// Returns whether the picture is complete.
    fn unpack(&mut self, mut data: &[u8], palette: &[[u8; 4]]) -> Result<bool, &'static str> {
        use miniz_oxide::inflate::core::inflate_flags::TINFL_FLAG_HAS_MORE_INPUT;
        loop {
            let (status, read, written) = decompress(
                &mut self.inflate,
                data,
                &mut self.window,
                self.position,
                TINFL_FLAG_PARSE_ZLIB_HEADER | TINFL_FLAG_HAS_MORE_INPUT,
            );
            data = &data[read..];
            for index in self.position..self.position + written {
                self.current[self.filled] = self.window[index];
                self.filled += 1;
                if self.filled == self.current.len() {
                    self.finish_row(palette)?;
                    if self.shrink.row == self.shrink.height {
                        return Ok(true);
                    }
                }
            }
            self.position = (self.position + written) % WINDOW;
            match status {
                TINFLStatus::HasMoreOutput => {}
                TINFLStatus::NeedsMoreInput => return Ok(false),
                TINFLStatus::Done => return Ok(true),
                _ => return Err("damaged PNG data"),
            }
        }
    }

    fn finish_row(&mut self, palette: &[[u8; 4]]) -> Result<(), &'static str> {
        let Some((filter, row)) = self.current.split_first_mut() else {
            return Ok(());
        };
        for index in 0..row.len() {
            let before = |row: &[u8]| index.checked_sub(self.channels).map_or(0, |at| row[at]);
            let (left, up, corner) = (before(row), self.previous[index], before(&self.previous));
            let guess = match *filter {
                0 => 0,
                1 => left,
                2 => up,
                3 => left.midpoint(up),
                4 => paeth(left, up, corner),
                _ => return Err("damaged PNG row"),
            };
            row[index] = row[index].wrapping_add(guess);
        }
        let pixels = row.chunks_exact(self.channels).map(|pixel| match *pixel {
            [index] if self.has_palette => {
                palette.get(usize::from(index)).copied().unwrap_or([0; 4])
            }
            [gray] => [gray, gray, gray, 255],
            [gray, opacity] => [gray, gray, gray, opacity],
            [red, green, blue] => [red, green, blue, 255],
            [red, green, blue, opacity] => [red, green, blue, opacity],
            _ => [0; 4],
        });
        self.shrink.add_row(pixels);
        self.previous.copy_from_slice(row);
        self.filled = 0;
        Ok(())
    }
}

fn paeth(left: u8, up: u8, corner: u8) -> u8 {
    let (a, b, c) = (i16::from(left), i16::from(up), i16::from(corner));
    let (to_a, to_b, to_c) = ((b - c).abs(), (a - c).abs(), (a + b - 2 * c).abs());
    if to_a <= to_b && to_a <= to_c {
        left
    } else if to_b <= to_c {
        up
    } else {
        corner
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_png(
        color: png::ColorType,
        filter: png::Filter,
        pixel: impl Fn(u32, u32) -> Vec<u8>,
    ) -> Vec<u8> {
        let mut data = Vec::new();
        let mut encoder = png::Encoder::new(&mut data, 120, 60);
        encoder.set_color(color);
        encoder.set_filter(filter);
        if color == png::ColorType::Indexed {
            encoder.set_palette(vec![200, 100, 0, 0, 0, 250]);
            encoder.set_trns(vec![255, 0]);
        }
        let pixels: Vec<u8> = (0..60)
            .flat_map(|y| (0..120).map(move |x| (x, y)))
            .flat_map(|(x, y)| pixel(x, y))
            .collect();
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&pixels)
            .unwrap();
        data
    }

    #[test]
    fn shrinks_pngs_onto_the_background() {
        // Orange on the left, nothing on the right.
        let left = |x: u32| x < 60;
        let rgba = |x: u32, _: u32| {
            if left(x) {
                vec![200, 100, 0, 255]
            } else {
                vec![9, 9, 9, 0]
            }
        };
        let indexed = |x: u32, _: u32| vec![u8::from(!left(x))];
        let mut files = vec![encode_png(
            png::ColorType::Indexed,
            png::Filter::NoFilter,
            indexed,
        )];
        for filter in [
            png::Filter::Sub,
            png::Filter::Up,
            png::Filter::Avg,
            png::Filter::Paeth,
        ] {
            files.push(encode_png(png::ColorType::Rgba, filter, rgba));
        }
        for file in files {
            let picture = decode_png(&file, 40, [30, 30, 30]).unwrap();
            assert_eq!((picture.width(), picture.height()), (40, 20));
            for (index, pixel) in picture.as_slice().iter().enumerate() {
                let wanted = if index % 40 < 20 {
                    [200, 100, 0]
                } else {
                    [30, 30, 30]
                };
                assert_eq!([pixel.r, pixel.g, pixel.b], wanted);
            }
            // Cut off or damaged files are errors, not panics.
            for length in 0..file.len() {
                let _ = decode_png(&file[..length], 40, [0; 3]);
                let mut broken = file.clone();
                broken[length] ^= 0x55;
                let _ = decode_png(&broken, 40, [0; 3]);
            }
        }
    }

    #[test]
    fn keeps_colors_of_a_gradient() {
        let file = encode_png(png::ColorType::Rgb, png::Filter::Adaptive, |x, y| {
            vec![x as u8, y as u8, 7]
        });
        let picture = decode_png(&file, 200, [0; 3]).unwrap();
        assert_eq!((picture.width(), picture.height()), (120, 60));
        let pixel = picture.as_slice()[59 * 120 + 119];
        assert_eq!((pixel.r, pixel.g, pixel.b), (119, 59, 7));
    }

    #[test]
    fn chooses_and_encodes() {
        let entries = || {
            [32, 400, 48]
                .map(|size| Entry {
                    width: size,
                    height: size,
                    relative_path: String::new(),
                })
                .into()
        };
        assert_eq!(choose(entries(), 80).unwrap().width, 400);
        assert_eq!(choose(entries(), 999).unwrap().width, 400);
        assert_eq!(choose(entries(), 40).unwrap().width, 48);
        assert!(choose(Vec::new(), 40).is_none());
        assert_eq!(encode("a b/ü.png"), "a%20b/%C3%BC.png");
    }
}
