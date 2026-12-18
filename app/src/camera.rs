//! Shows the cameras set up in Moonraker, one picture at a time. Asking for single
//! pictures instead of a stream means that a slow device shows fewer, not older ones.

use crate::{discover, jpeg, locale::tr, settings::Endpoint};
use serde::Deserialize;
use slint::{Rgb8Pixel, SharedPixelBuffer};
use std::{
    io::{self, Read, Write},
    net::{TcpStream, ToSocketAddrs},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

const TIMEOUT: Duration = Duration::from_secs(4);
const RETRY_DELAY: Duration = Duration::from_secs(2);
/// How often the picture rate is measured, and logged.
const RATE_INTERVAL: Duration = Duration::from_secs(2);
const LOG_INTERVAL: Duration = Duration::from_secs(30);
const MAX_PICTURE: usize = 512 * 1024;
const MAX_HEAD: usize = 4 * 1024;
const STACK_SIZE: usize = if cfg!(target_os = "espidf") {
    16 * 1024
} else {
    1024 * 1024
};

/// Fits a picture into the available space while it is decoded, so the full-size
/// picture never has to be in memory.
pub struct Canvas {
    space: (u32, u32),
    /// Fill the space and cut off what sticks out, instead of showing all.
    cover: bool,
    turn: Turn,
    buffer: SharedPixelBuffer<Rgb8Pixel>,
    /// The source column and row for each one of the picture, before turning it.
    columns: Vec<u16>,
    rows: Vec<u16>,
    /// Where the first pixel goes, and how far the next column and row are.
    origin: isize,
    steps: (isize, isize),
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Turn {
    /// Clockwise, in quarters.
    quarters: u32,
    flip_x: bool,
    flip_y: bool,
}

impl Canvas {
    pub fn new(space: (u32, u32), turn: Turn) -> Self {
        Self {
            space,
            cover: false,
            turn,
            buffer: SharedPixelBuffer::new(0, 0),
            columns: Vec::new(),
            rows: Vec::new(),
            origin: 0,
            steps: (0, 0),
        }
    }

    /// Fills the space, cutting off the picture's sides or top and bottom.
    pub fn covering(mut self, cover: bool) -> Self {
        self.cover = cover;
        self
    }

    /// Returns how often the decoder may halve the size, at most three times, staying at
    /// least as large as shown so the picture is never stretched.
    pub fn begin(&mut self, width: u32, height: u32) -> u32 {
        let (width, height) = (width.clamp(1, 8192), height.clamp(1, 8192));
        let sideways = self.turn.quarters % 2 == 1;
        let (space_x, space_y) = if sideways {
            (self.space.1, self.space.0)
        } else {
            self.space
        };
        let wider = width * space_y >= height * space_x;
        // The part of the picture that is shown.
        let (seen_x, seen_y) = match (self.cover, wider) {
            (false, _) => (width, height),
            (true, true) => ((height * space_x / space_y).clamp(1, width), height),
            (true, false) => (width, (width * space_y / space_x).clamp(1, height)),
        };
        let (fit_x, fit_y) = if self.cover {
            (space_x.max(1), space_y.max(1))
        } else if wider {
            (space_x, (height * space_x / width).max(1))
        } else {
            ((width * space_y / height).max(1), space_y)
        };
        let halvings = (0..=3)
            .rev()
            .find(|shift| (seen_x >> shift) >= fit_x && (seen_y >> shift) >= fit_y)
            .unwrap_or(0);
        let map = |fit: u32, size: u32, seen: u32| -> Vec<u16> {
            let (size, seen) = ((size >> halvings).max(1), (seen >> halvings).max(1));
            let start = (size - seen.min(size)) / 2;
            (0..fit)
                .map(|at| (start + at * seen / fit) as u16)
                .collect()
        };
        self.columns = map(fit_x, width, seen_x);
        self.rows = map(fit_y, height, seen_y);

        let (out_x, out_y) = if sideways {
            (fit_y, fit_x)
        } else {
            (fit_x, fit_y)
        };
        self.buffer = SharedPixelBuffer::new(out_x, out_y);
        self.buffer.make_mut_bytes().fill(0);
        // The position is linear in column and row, whatever the turn.
        let place = |column: u32, row: u32| {
            let x = if self.turn.flip_x {
                fit_x - 1 - column
            } else {
                column
            };
            let y = if self.turn.flip_y {
                fit_y - 1 - row
            } else {
                row
            };
            let (x, y) = match self.turn.quarters % 4 {
                0 => (x, y),
                1 => (fit_y - 1 - y, x),
                2 => (fit_x - 1 - x, fit_y - 1 - y),
                _ => (y, fit_x - 1 - x),
            };
            (y * out_x + x) as isize
        };
        self.origin = place(0, 0);
        self.steps = (
            if fit_x > 1 {
                place(1, 0) - self.origin
            } else {
                0
            },
            if fit_y > 1 {
                place(0, 1) - self.origin
            } else {
                0
            },
        );
        halvings
    }

    pub fn finish(self) -> SharedPixelBuffer<Rgb8Pixel> {
        self.buffer
    }

    /// `pixels` holds rows of red, green and blue bytes.
    pub fn block(&mut self, left: usize, top: usize, width: usize, pixels: &[u8]) {
        if width == 0 {
            return;
        }
        let height = pixels.len() / (width * 3);
        let within = |map: &[u16], start: usize, length: usize| {
            map.partition_point(|at| usize::from(*at) < start)
                ..map.partition_point(|at| usize::from(*at) < start + length)
        };
        let columns = within(&self.columns, left, width);
        let rows = within(&self.rows, top, height);
        if columns.is_empty() || rows.is_empty() {
            return;
        }
        let output = self.buffer.make_mut_slice();
        for row in rows {
            let line = (usize::from(self.rows[row]) - top) * width;
            let mut at =
                self.origin + self.steps.1 * row as isize + self.steps.0 * columns.start as isize;
            for column in columns.clone() {
                let from = (line + usize::from(self.columns[column]) - left) * 3;
                output[at as usize] =
                    Rgb8Pixel::new(pixels[from], pixels[from + 1], pixels[from + 2]);
                at += self.steps.0;
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Source {
    pub host: String,
    pub port: u16,
    pub path: String,
}

#[derive(Clone, Debug, PartialEq)]
struct Camera {
    name: String,
    sources: Vec<Source>,
    turn: Turn,
}

#[derive(Deserialize)]
struct CameraList {
    result: CameraListResult,
}

#[derive(Deserialize)]
struct CameraListResult {
    webcams: Vec<CameraEntry>,
}

#[derive(Deserialize)]
#[serde(default)]
struct CameraEntry {
    name: String,
    enabled: bool,
    snapshot_url: Option<String>,
    stream_url: Option<String>,
    flip_horizontal: bool,
    flip_vertical: bool,
    rotation: i32,
}

impl Default for CameraEntry {
    fn default() -> Self {
        Self {
            name: String::new(),
            enabled: true,
            snapshot_url: None,
            stream_url: None,
            flip_horizontal: false,
            flip_vertical: false,
            rotation: 0,
        }
    }
}

fn cameras(text: &str, moonraker: &Endpoint) -> Vec<Camera> {
    let list: CameraList = match serde_json::from_str(text) {
        Ok(list) => list,
        Err(error) => {
            log::warn!("camera list: {error}");
            return Vec::new();
        }
    };
    list.result
        .webcams
        .into_iter()
        .filter(|entry| entry.enabled)
        .map(|entry| {
            let mut found = Vec::new();
            for url in [entry.snapshot_url, entry.stream_url].into_iter().flatten() {
                for source in sources(&url, moonraker) {
                    if !found.contains(&source) {
                        found.push(source);
                    }
                }
            }
            Camera {
                name: entry.name,
                sources: found,
                turn: Turn {
                    quarters: entry.rotation.rem_euclid(360) as u32 / 90,
                    flip_x: entry.flip_horizontal,
                    flip_y: entry.flip_vertical,
                },
            }
        })
        .collect()
}

/// A path alone belongs to the printer's web interface, usually on port 80.
fn sources(url: &str, moonraker: &Endpoint) -> Vec<Source> {
    let url = url.trim();
    let source = |host: &str, port, path: &str| Source {
        host: if matches!(host, "localhost" | "127.0.0.1") {
            moonraker.host.clone()
        } else {
            host.to_owned()
        },
        port,
        // The same server also offers single pictures.
        path: match path.strip_suffix("/webrtc") {
            Some(base) => format!("{base}/?action=snapshot"),
            None => path.to_owned(),
        },
    };
    if url.is_empty() || !url.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Vec::new();
    }
    if let Some(rest) = url.strip_prefix("http://") {
        let (authority, path) = match rest.find(['/', '?']) {
            Some(at) if rest[at..].starts_with('/') => (&rest[..at], rest[at..].to_owned()),
            Some(at) => (&rest[..at], format!("/{}", &rest[at..])),
            None => (rest, "/".to_owned()),
        };
        let authority = authority.rsplit('@').next().unwrap_or_default();
        let (host, port) = match authority.rsplit_once(':') {
            Some((host, port)) => match port.parse() {
                Ok(port) => (host, port),
                Err(_) => return Vec::new(),
            },
            None => (authority, 80),
        };
        return vec![source(host, port, &path)];
    }
    if url.contains("://") {
        return Vec::new();
    }
    let path = format!("/{}", url.trim_start_matches('/'));
    let mut ports = vec![80, moonraker.port];
    if moonraker.port != 7125 {
        ports.reverse();
    }
    ports.dedup();
    ports
        .into_iter()
        .map(|port| source(&moonraker.host, port, &path))
        .collect()
}

const JPEG: &[u8] = b"\xff\xd8\xff";

/// Reads one picture into `picture`, also from the start of a stream. It has to start with
/// one of `starts`.
pub(crate) fn fetch(source: &Source, starts: &[&[u8]], picture: &mut Vec<u8>) -> io::Result<()> {
    let invalid = |text: &str| io::Error::new(io::ErrorKind::InvalidData, text.to_owned());
    let address = (source.host.as_str(), source.port)
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| invalid("no address"))?;
    let mut stream = TcpStream::connect_timeout(&address, TIMEOUT)?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    let Source { host, port, path } = source;
    stream.write_all(
        format!("GET {path} HTTP/1.0\r\nHost: {host}:{port}\r\nConnection: close\r\n\r\n")
            .as_bytes(),
    )?;
    let deadline = Instant::now() + 2 * TIMEOUT;
    let mut length = None;
    picture.clear();
    let mut started = false;
    let mut part = [0; 2048];
    loop {
        let read = stream.read(&mut part)?;
        if read == 0 {
            break;
        }
        picture.extend_from_slice(&part[..read]);
        if !started {
            // Everything in front is headers, of the answer and a stream's first part.
            let Some(start) = starts.iter().find_map(|start| find(picture, start)) else {
                if picture.len() > MAX_HEAD {
                    return Err(invalid("not a picture"));
                }
                continue;
            };
            let head = String::from_utf8_lossy(&picture[..start]).to_ascii_lowercase();
            if !head.split(' ').nth(1).is_some_and(|status| status == "200") {
                return Err(invalid("refused"));
            }
            length = head
                .lines()
                .filter_map(|line| line.strip_prefix("content-length:"))
                .next_back()
                .and_then(|length| length.trim().parse::<usize>().ok());
            if length.is_some_and(|length| length > MAX_PICTURE) {
                return Err(io::ErrorKind::FileTooLarge.into());
            }
            picture.drain(..start);
            if let Some(length) = length {
                picture.reserve_exact((length + part.len()).saturating_sub(picture.len()));
            }
            started = true;
        }
        if let Some(length) = length {
            if picture.len() >= length {
                picture.truncate(length);
                return Ok(());
            }
        } else if let Some(end) = find(
            &picture[picture.len().saturating_sub(read + 4)..],
            b"\r\n--",
        ) {
            // The next part of a stream that doesn't tell its lengths.
            picture.truncate(picture.len().saturating_sub(read + 4) + end);
            return Ok(());
        }
        if picture.len() > MAX_PICTURE {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        if Instant::now() > deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
    }
    if started && length.is_none() {
        Ok(())
    } else {
        Err(io::ErrorKind::UnexpectedEof.into())
    }
}

fn find(data: &[u8], pattern: &[u8]) -> Option<usize> {
    data.windows(pattern.len()).position(|part| part == pattern)
}

#[derive(Default)]
pub struct Output {
    /// Taken by the UI; the next picture is only fetched afterwards.
    pub picture: Option<SharedPixelBuffer<Rgb8Pixel>>,
    /// Why there is no picture.
    pub problem: Option<String>,
    pub name: String,
    pub count: usize,
    pub per_second: f32,
}

struct Inner {
    stop: AtomicBool,
    output: Mutex<Output>,
}

/// Runs the camera; dropping it stops it.
pub struct Feed(Arc<Inner>);

impl Drop for Feed {
    fn drop(&mut self) {
        self.0.stop.store(true, Ordering::Relaxed);
    }
}

impl Feed {
    /// `index` counts on past the last camera to the first. Pictures are at least
    /// `interval` apart.
    pub fn start(
        host: &str,
        index: usize,
        space: (u32, u32),
        cover: bool,
        interval: Duration,
    ) -> Result<Self, String> {
        let endpoint = Endpoint::parse(host)?;
        let inner = Arc::new(Inner {
            stop: AtomicBool::new(false),
            output: Mutex::default(),
        });
        thread::Builder::new()
            .name("camera".into())
            .stack_size(STACK_SIZE)
            .spawn({
                let inner = inner.clone();
                move || inner.run(&endpoint, index, space, cover, interval)
            })
            .map_err(|error| error.to_string())?;
        Ok(Self(inner))
    }

    pub fn output(&self) -> MutexGuard<'_, Output> {
        self.0.output()
    }
}

impl Inner {
    fn output(&self) -> MutexGuard<'_, Output> {
        self.output
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    fn fail(&self, key: &'static str) {
        log::warn!("camera: {key}");
        self.output().problem = Some(tr(key).into());
        let retry = Instant::now() + RETRY_DELAY;
        while Instant::now() < retry && !self.stopped() {
            thread::sleep(Duration::from_millis(50));
        }
    }

    fn run(
        &self,
        endpoint: &Endpoint,
        index: usize,
        space: (u32, u32),
        cover: bool,
        interval: Duration,
    ) {
        let mut picture = Vec::new();
        while !self.stopped() {
            let list = (endpoint.host.as_str(), endpoint.port)
                .to_socket_addrs()
                .ok()
                .into_iter()
                .flatten()
                .find_map(|address| {
                    discover::get(endpoint, address, "server/webcams/list", TIMEOUT)
                });
            let Some(list) = list else {
                self.fail("camera_offline");
                continue;
            };
            let cameras = cameras(&list.body, endpoint);
            if cameras.is_empty() {
                self.fail("camera_none");
                continue;
            }
            let camera = &cameras[index % cameras.len()];
            {
                let mut output = self.output();
                output.name.clone_from(&camera.name);
                output.count = cameras.len();
            }
            self.show(camera, space, cover, interval, &mut picture);
        }
    }

    /// Returns when the camera stops answering.
    fn show(
        &self,
        camera: &Camera,
        space: (u32, u32),
        cover: bool,
        interval: Duration,
        picture: &mut Vec<u8>,
    ) {
        let mut source = None;
        let mut since = Instant::now();
        let mut count = 0;
        let mut logged = Instant::now();
        while !self.stopped() {
            let started = Instant::now();
            let result = match source {
                Some(source) => fetch(source, &[JPEG], picture),
                None => {
                    let mut result = Err(io::ErrorKind::NotFound.into());
                    for candidate in &camera.sources {
                        result = fetch(candidate, &[JPEG], picture);
                        match &result {
                            Ok(()) => {
                                source = Some(candidate);
                                break;
                            }
                            Err(error) => log::warn!(
                                "camera {}:{}{}: {error}",
                                candidate.host,
                                candidate.port,
                                candidate.path
                            ),
                        }
                    }
                    result
                }
            };
            if let Err(error) = result {
                return self.fail(match error.kind() {
                    io::ErrorKind::FileTooLarge => "camera_large",
                    io::ErrorKind::InvalidData => "camera_format",
                    _ => "camera_offline",
                });
            }
            let fetched = started.elapsed();
            let mut canvas = Canvas::new(space, camera.turn).covering(cover);
            if let Err(error) = jpeg::decode(picture, &mut canvas) {
                log::warn!("camera picture: {error}");
                return self.fail("camera_format");
            }
            let decoded = started.elapsed() - fetched;
            count += 1;
            {
                let mut output = self.output();
                output.picture = Some(canvas.finish());
                output.problem = None;
                let elapsed = since.elapsed();
                if elapsed >= RATE_INTERVAL {
                    output.per_second = count as f32 / elapsed.as_secs_f32();
                    count = 0;
                    since = Instant::now();
                }
                if logged.elapsed() >= LOG_INTERVAL && output.per_second > 0.0 {
                    logged = Instant::now();
                    log::info!(
                        "camera: {:.1} pictures/s; last {} KB, fetched in {} ms, decoded in {} ms; stack {}",
                        output.per_second,
                        picture.len() / 1024,
                        fetched.as_millis(),
                        decoded.as_millis(),
                        crate::stack_left()
                    );
                }
            }
            while !self.stopped()
                && (started.elapsed() < interval || self.output().picture.is_some())
            {
                thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn finds_camera_addresses() {
        let moonraker = Endpoint::parse("voron.lan").unwrap();
        let list = cameras(
            r#"{"result":{"webcams":[
                {"name":"a","snapshot_url":"/webcam/snapshot","stream_url":"/webcam/stream","rotation":90},
                {"name":"off","enabled":false,"snapshot_url":"/x"},
                {"name":"b","snapshot_url":"http://127.0.0.1:8080/shot?x=1","stream_url":"https://no","flip_horizontal":true},
                {"name":"c","snapshot_url":"","stream_url":"http://cam/webcam/webrtc"}]}}"#,
            &moonraker,
        );
        let urls: Vec<Vec<String>> = list
            .iter()
            .map(|camera| {
                let url = |s: &Source| format!("{}:{}{}", s.host, s.port, s.path);
                camera.sources.iter().map(url).collect()
            })
            .collect();
        assert_eq!(
            urls,
            [
                vec![
                    "voron.lan:80/webcam/snapshot",
                    "voron.lan:7125/webcam/snapshot",
                    "voron.lan:80/webcam/stream",
                    "voron.lan:7125/webcam/stream"
                ],
                vec!["voron.lan:8080/shot?x=1"],
                vec!["cam:80/webcam/?action=snapshot"],
            ]
        );
        assert_eq!(list[0].turn.quarters, 1);
        assert!(list[1].turn.flip_x);
    }

    #[test]
    fn reads_a_picture_from_snapshots_and_streams() {
        let jpeg = b"\xff\xd8\xff\xe0picture\r\nmore";
        let with_length = format!("Content-Length: {}\r\n", jpeg.len());
        for (head, tail) in [
            (format!("HTTP/1.1 200 OK\r\n{with_length}\r\n"), ""),
            ("HTTP/1.1 200 OK\r\n\r\n".to_owned(), ""),
            (
                format!("HTTP/1.1 200 OK\r\n\r\n--b\r\n{with_length}\r\n"),
                "\r\n--b\r\n",
            ),
            (
                "HTTP/1.1 200 OK\r\n\r\n--b\r\nContent-Type: image/jpeg\r\n\r\n".to_owned(),
                "\r\n--b\r\n",
            ),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let server = thread::spawn(move || {
                let mut stream = listener.accept().unwrap().0;
                let _ = stream.read(&mut [0; 512]).unwrap();
                for byte in [head.as_bytes(), jpeg, tail.as_bytes()].concat() {
                    let _ = stream.write_all(&[byte]);
                }
            });
            let source = Source {
                host: "127.0.0.1".into(),
                port,
                path: "/".into(),
            };
            let mut picture = Vec::new();
            fetch(&source, &[JPEG], &mut picture).unwrap();
            assert_eq!(picture, jpeg);
            server.join().unwrap();
        }
    }

    /// Draws a picture with a red top left quarter in blocks of 8.
    fn draw(space: (u32, u32), turn: Turn) -> (u32, u32, Vec<bool>) {
        draw_with(Canvas::new(space, turn))
    }

    fn draw_with(mut canvas: Canvas) -> (u32, u32, Vec<bool>) {
        let shift = canvas.begin(64, 32);
        let (width, height) = (64 >> shift, 32 >> shift);
        for top in (0..height).step_by(8) {
            for left in (0..width).step_by(8) {
                let mut pixels = Vec::new();
                for y in top..(top + 8).min(height) {
                    for x in left..left + 8 {
                        let red = x < width / 2 && y < height / 2;
                        pixels.extend([if red { 255 } else { 0 }, 9, 9]);
                    }
                }
                canvas.block(left, top, 8, &pixels);
            }
        }
        let buffer = canvas.buffer;
        let pixels = buffer.as_slice();
        assert!(pixels.iter().all(|pixel| pixel.g == 9), "gaps");
        let (w, h) = (buffer.width(), buffer.height());
        let red = |x: u32, y: u32| pixels[(y * w + x) as usize].r == 255;
        (
            w,
            h,
            vec![red(0, 0), red(w - 1, 0), red(0, h - 1), red(w - 1, h - 1)],
        )
    }

    #[test]
    fn fits_and_turns_pictures() {
        let turn = |quarters, flip_x, flip_y| Turn {
            quarters,
            flip_x,
            flip_y,
        };
        let corner = |at: usize| (0..4).map(|corner| corner == at).collect::<Vec<_>>();
        assert_eq!(draw((32, 32), turn(0, false, false)), (32, 16, corner(0)));
        assert_eq!(draw((100, 20), turn(0, true, false)), (40, 20, corner(1)));
        assert_eq!(draw((50, 50), turn(0, false, true)), (50, 25, corner(2)));
        assert_eq!(draw((20, 40), turn(1, false, false)), (20, 40, corner(1)));
        assert_eq!(draw((24, 24), turn(2, false, false)), (24, 12, corner(3)));
        assert_eq!(draw((20, 40), turn(3, false, false)), (20, 40, corner(2)));
        assert_eq!(draw((128, 128), turn(0, false, false)).0, 128);
        // Filling an upright space shows the middle of a wide picture.
        let upright = Canvas::new((20, 40), turn(0, false, false)).covering(true);
        assert_eq!(draw_with(upright), (20, 40, corner(0)));
        let flat = Canvas::new((60, 10), turn(0, false, false)).covering(true);
        assert_eq!(draw_with(flat), (60, 10, corner(0)));
    }
}
