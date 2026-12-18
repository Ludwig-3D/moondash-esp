//! The print files on the printer: folder listings and the cards' pictures, loaded
//! one after another on a thread of their own.

use crate::{
    settings::Endpoint,
    thumbnail::{self, Entry, encode},
};
use serde::Deserialize;
use std::borrow::Cow;
use std::{
    io::{Read, Write},
    net::{TcpStream, ToSocketAddrs},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

const TIMEOUT: Duration = Duration::from_secs(8);
/// A folder with a few hundred files takes about 250 KB.
const MAX_LISTING: usize = 2 * 1024 * 1024;
/// Decoding a picture took 12.5 KB.
const STACK_SIZE: usize = if cfg!(target_os = "espidf") {
    18 * 1024
} else {
    1024 * 1024
};
const EXTENSIONS: [&str; 3] = [".gcode", ".gco", ".g"];
/// Moonraker gives two or three sizes; more are ignored.
const MAX_PICTURES: usize = 4;
/// Tools a file can use; AFC has at most a few units of four or eight lanes.
const MAX_TOOLS: usize = 32;
/// For tools without a color.
const NO_COLOR: u32 = 0x434343;

/// A tool a file prints with, as `T{index}`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tool {
    pub index: u8,
    pub color: u32,
}

/// Where a text is in a listing's `text`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Span(u32, u32);

/// A folder or a print file. Its texts are in its listing, so a folder of hundreds of
/// files takes two large blocks of memory, not thousands of small ones: the device
/// keeps small blocks in its scarce internal memory.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Item {
    name: Span,
    pub folder: bool,
    pub modified: f64,
    /// How long the slicer expects it to print.
    pub seconds: Option<f32>,
    filament: Span,
    pub grams: Option<f32>,
    pub layer_height: Option<f32>,
    /// The picture closest to the size wanted, and its size.
    picture: Option<(u32, u32, Span)>,
    /// Where its tools are in the listing's `tools`.
    tools: (u32, u32),
}

/// The items of one folder.
#[derive(Debug, Default)]
pub struct Listing {
    /// From the top folder, without slashes around it; "" is the top folder.
    pub folder: String,
    text: String,
    tools: Vec<Tool>,
    pub items: Vec<Item>,
}

impl Listing {
    fn text(&self, span: Span) -> &str {
        self.text
            .get(span.0 as usize..span.1 as usize)
            .unwrap_or_default()
    }

    pub fn name(&self, item: &Item) -> &str {
        self.text(item.name)
    }

    /// The name without the usual ending.
    pub fn shown_name(&self, item: &Item) -> &str {
        let name = self.name(item);
        match has_ending(name) {
            Some(length) if !item.folder => &name[..name.len() - length],
            _ => name,
        }
    }

    pub fn filament(&self, item: &Item) -> &str {
        self.text(item.filament)
    }

    /// From the top folder.
    pub fn path(&self, item: &Item) -> String {
        match self.folder.as_str() {
            "" => self.name(item).to_owned(),
            folder => format!("{folder}/{}", self.name(item)),
        }
    }

    /// The tools it uses: those it has filament for.
    pub fn tools(&self, item: &Item) -> &[Tool] {
        self.tools
            .get(item.tools.0 as usize..item.tools.1 as usize)
            .unwrap_or_default()
    }

    pub(crate) fn picture(&self, item: &Item) -> Option<Entry> {
        let (width, height, path) = item.picture?;
        Some(Entry::new(width, height, self.text(path).to_owned()))
    }

    /// Folders first, then the newest or by name.
    pub fn sort(&mut self, by_name: bool) {
        let text = &self.text;
        let name = |item: &Item| {
            text.get(item.name.0 as usize..item.name.1 as usize)
                .unwrap_or_default()
                .chars()
                .flat_map(char::to_lowercase)
        };
        self.items.sort_by(|a, b| {
            b.folder.cmp(&a.folder).then_with(|| {
                if by_name {
                    name(a).cmp(name(b))
                } else {
                    b.modified.total_cmp(&a.modified)
                }
            })
        });
    }
}

#[derive(Deserialize)]
struct Answer<'a> {
    #[serde(borrow)]
    result: Directory<'a>,
}

#[derive(Deserialize)]
struct Directory<'a> {
    #[serde(default, borrow)]
    dirs: Vec<Dir<'a>>,
    #[serde(default, borrow)]
    files: Vec<File<'a>>,
}

#[derive(Deserialize)]
struct Dir<'a> {
    #[serde(borrow)]
    dirname: Cow<'a, str>,
    #[serde(default)]
    modified: f64,
}

#[derive(Deserialize)]
struct File<'a> {
    #[serde(borrow)]
    filename: Cow<'a, str>,
    #[serde(default)]
    modified: f64,
    estimated_time: Option<f32>,
    #[serde(default)]
    filament_type: Materials,
    filament_weight_total: Option<f32>,
    layer_height: Option<f32>,
    #[serde(default, borrow)]
    thumbnails: Few<Picture<'a>, MAX_PICTURES>,
    #[serde(default, borrow)]
    filament_colors: Few<Cow<'a, str>, MAX_TOOLS>,
    #[serde(default, borrow)]
    filament_weights: Few<Weight<'a>, MAX_TOOLS>,
}

#[derive(Deserialize)]
struct Picture<'a> {
    width: u32,
    height: u32,
    #[serde(borrow)]
    relative_path: Cow<'a, str>,
}

/// The first few of a list, without a block of memory for each file.
struct Few<T, const N: usize>([Option<T>; N]);

impl<T, const N: usize> Default for Few<T, N> {
    fn default() -> Self {
        Self(std::array::from_fn(|_| None))
    }
}

impl<T, const N: usize> Few<T, N> {
    fn iter(&self) -> impl Iterator<Item = &T> + Clone {
        self.0.iter().flatten()
    }
}

impl<'de, T: Deserialize<'de>, const N: usize> Deserialize<'de> for Few<T, N> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visit<T, const N: usize>(std::marker::PhantomData<T>);
        impl<'de, T: Deserialize<'de>, const N: usize> serde::de::Visitor<'de> for Visit<T, N> {
            type Value = Few<T, N>;
            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("a list")
            }
            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(Few::default())
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                let mut few = Few::default();
                let mut index = 0;
                while let Some(value) = seq.next_element::<T>()? {
                    if let Some(slot) = few.0.get_mut(index) {
                        *slot = Some(value);
                        index += 1;
                    }
                }
                Ok(few)
            }
        }
        deserializer.deserialize_any(Visit(std::marker::PhantomData))
    }
}

/// Each tool's material as "ABS;PLA", from that, a list, or a list written as text.
#[derive(Default)]
struct Materials(String);

impl Materials {
    fn add(&mut self, part: &str) {
        let part = part.trim_matches(|c: char| c.is_whitespace() || "[]\"'".contains(c));
        if !self.0.is_empty() {
            self.0.push(';');
        }
        self.0.push_str(part);
    }
}

impl<'de> Deserialize<'de> for Materials {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visit;
        impl<'de> serde::de::Visitor<'de> for Visit {
            type Value = Materials;
            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("materials")
            }
            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(Materials::default())
            }
            fn visit_str<E>(self, text: &str) -> Result<Self::Value, E> {
                let mut materials = Materials::default();
                text.split([';', ',']).for_each(|part| materials.add(part));
                Ok(materials)
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                let mut materials = Materials::default();
                while let Some(part) = seq.next_element::<Cow<'de, str>>()? {
                    materials.add(&part);
                }
                Ok(materials)
            }
        }
        deserializer.deserialize_any(Visit)
    }
}

/// Slicers write weights as numbers or texts.
#[derive(Deserialize)]
#[serde(untagged)]
enum Weight<'a> {
    Number(f64),
    #[serde(borrow)]
    Text(Cow<'a, str>),
}

impl Weight<'_> {
    fn grams(&self) -> f64 {
        match self {
            Self::Number(grams) => *grams,
            Self::Text(text) => text.trim().parse().unwrap_or_default(),
        }
    }
}

/// The pictures fit into a square of `size` pixels.
fn parse(folder: &str, body: &[u8], size: u32) -> Result<Listing, String> {
    let answer: Answer = serde_json::from_slice(body).map_err(|error| error.to_string())?;
    let Directory { dirs, files } = answer.result;
    let files: Vec<_> = files
        .into_iter()
        .filter(|file| !file.filename.starts_with('.') && has_ending(&file.filename).is_some())
        .collect();
    let dirs: Vec<_> = dirs
        .into_iter()
        .filter(|dir| !dir.dirname.starts_with('.'))
        .collect();
    let length = dirs.iter().map(|dir| dir.dirname.len()).sum::<usize>()
        + files
            .iter()
            .map(|file| {
                file.filename.len()
                    + file.filament_type.0.len()
                    + chosen(file, size).map_or(0, |(_, _, path)| path.len())
            })
            .sum::<usize>();
    let mut text = String::with_capacity(length);
    let mut keep = |part: &str| {
        let start = text.len() as u32;
        text.push_str(part);
        Span(start, text.len() as u32)
    };
    let mut tools = Vec::with_capacity(files.iter().map(|file| used(file).count()).sum());
    let mut items = Vec::with_capacity(dirs.len() + files.len());
    for dir in &dirs {
        items.push(Item {
            name: keep(&dir.dirname),
            folder: true,
            modified: dir.modified,
            seconds: None,
            filament: Span::default(),
            grams: None,
            layer_height: None,
            picture: None,
            tools: (0, 0),
        });
    }
    for file in &files {
        items.push(Item {
            name: keep(&file.filename),
            folder: false,
            modified: file.modified,
            seconds: file.estimated_time,
            filament: keep(&file.filament_type.0),
            grams: file.filament_weight_total,
            layer_height: file.layer_height,
            picture: chosen(file, size).map(|(width, height, path)| (width, height, keep(path))),
            tools: {
                let start = tools.len() as u32;
                tools.extend(used(file));
                (start, tools.len() as u32)
            },
        });
    }
    Ok(Listing {
        folder: folder.to_owned(),
        text,
        tools,
        items,
    })
}

/// The smallest picture that covers `size`, or the largest.
fn chosen<'b>(file: &'b File<'_>, size: u32) -> Option<(u32, u32, &'b str)> {
    let pictures = file.thumbnails.iter();
    let side = |picture: &&Picture| picture.width.max(picture.height);
    pictures
        .clone()
        .filter(|picture| side(picture) >= size)
        .min_by_key(side)
        .or_else(|| pictures.max_by_key(side))
        .map(|picture| {
            (
                picture.width,
                picture.height,
                picture.relative_path.as_ref(),
            )
        })
}

/// The tools a file has filament for.
fn used<'b>(file: &'b File<'_>) -> impl Iterator<Item = Tool> + 'b {
    let weights = file.filament_weights.0.iter().enumerate();
    weights
        .filter(|(_, weight)| weight.as_ref().is_some_and(|weight| weight.grams() > 0.0))
        .map(|(index, _)| Tool {
            index: index as u8,
            color: file.filament_colors.0[index]
                .as_deref()
                .and_then(|color| u32::from_str_radix(color.trim_start_matches('#'), 16).ok())
                .unwrap_or(NO_COLOR),
        })
}

/// The length of the print file ending `name` has, if any.
fn has_ending(name: &str) -> Option<usize> {
    EXTENSIONS.iter().map(|end| end.len()).find(|&length| {
        name.len() > length
            && name.is_char_boundary(name.len() - length)
            && EXTENSIONS
                .iter()
                .any(|end| name[name.len() - length..].eq_ignore_ascii_case(end))
    })
}

/// HTTP/1.0, so the answer isn't chunked and ends with the connection.
fn get(endpoint: &Endpoint, path: &str) -> Result<Vec<u8>, String> {
    let address = (endpoint.host.as_str(), endpoint.port)
        .to_socket_addrs()
        .ok()
        .and_then(|mut addresses| addresses.next())
        .ok_or("no address")?;
    let mut stream =
        TcpStream::connect_timeout(&address, TIMEOUT).map_err(|error| error.to_string())?;
    let io = |error: std::io::Error| error.to_string();
    stream.set_read_timeout(Some(TIMEOUT)).map_err(io)?;
    stream.set_write_timeout(Some(TIMEOUT)).map_err(io)?;
    let request = format!(
        "GET {}/{path} HTTP/1.0\r\nHost: {}:{}\r\nConnection: close\r\n\r\n",
        endpoint.base_path(),
        endpoint.host,
        endpoint.port
    );
    stream.write_all(request.as_bytes()).map_err(io)?;
    let mut answer = Vec::new();
    stream
        .take(MAX_LISTING as u64 + 1)
        .read_to_end(&mut answer)
        .map_err(io)?;
    if answer.len() > MAX_LISTING {
        return Err("too large".into());
    }
    let end = answer
        .windows(4)
        .position(|part| part == b"\r\n\r\n")
        .ok_or("no answer")?;
    let head = String::from_utf8_lossy(&answer[..end]);
    let status = head.split(' ').nth(1).unwrap_or_default();
    if status != "200" {
        return Err(format!("HTTP {status}"));
    }
    answer.drain(..end + 4);
    Ok(answer)
}

/// What the thread has done since it was last asked.
#[derive(Default)]
pub struct Done {
    /// A folder and its items.
    pub listing: Option<(String, Result<Listing, String>)>,
    /// The file and its picture, or none if it couldn't be loaded.
    pub pictures: Vec<(String, Option<thumbnail::Picture>)>,
}

#[derive(Default)]
struct Wanted {
    folder: Option<String>,
    pictures: Vec<(String, Entry)>,
}

#[derive(Default)]
struct Inner {
    stop: AtomicBool,
    wanted: Mutex<Wanted>,
    done: Mutex<Done>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Loads listings and pictures; dropping it stops that.
pub struct Browser(Arc<Inner>);

impl Drop for Browser {
    fn drop(&mut self) {
        self.0.stop.store(true, Ordering::Relaxed);
    }
}

impl Browser {
    /// Pictures fit into a square of `size` pixels on the given background.
    pub fn start(host: &str, size: u32, background: [u8; 3]) -> Result<Self, String> {
        let endpoint = Endpoint::parse(host)?;
        let inner = Arc::new(Inner::default());
        thread::Builder::new()
            .name("files".into())
            .stack_size(STACK_SIZE)
            .spawn({
                let inner = inner.clone();
                move || inner.run(&endpoint, size, background)
            })
            .map_err(|error| error.to_string())?;
        Ok(Self(inner))
    }

    pub fn list(&self, folder: &str) {
        lock(&self.0.wanted).folder = Some(folder.to_owned());
    }

    /// Replaces the pictures still to load, most wanted first.
    pub(crate) fn want_pictures(&self, pictures: Vec<(String, Entry)>) {
        lock(&self.0.wanted).pictures = pictures;
    }

    pub fn take(&self) -> Done {
        std::mem::take(&mut *lock(&self.0.done))
    }
}

impl Inner {
    fn run(&self, endpoint: &Endpoint, size: u32, background: [u8; 3]) {
        while !self.stop.load(Ordering::Relaxed) {
            let (folder, picture) = {
                let mut wanted = lock(&self.wanted);
                let folder = wanted.folder.take();
                let picture = match folder {
                    None if !wanted.pictures.is_empty() => Some(wanted.pictures.remove(0)),
                    _ => None,
                };
                (folder, picture)
            };
            if let Some(folder) = folder {
                let query = format!(
                    "server/files/directory?path={}&extended=true",
                    encode(format!("gcodes/{folder}").trim_end_matches('/'))
                );
                let listing = get(endpoint, &query).and_then(|body| parse(&folder, &body, size));
                if let Err(error) = &listing {
                    log::warn!("files in '{folder}': {error}");
                }
                lock(&self.done).listing = Some((folder, listing));
            } else if let Some((file, entry)) = picture {
                let loaded = thumbnail::picture(endpoint, &file, &entry, size, background)
                    .inspect_err(|error| log::warn!("picture of {file}: {error}"))
                    .ok();
                lock(&self.done).pictures.push((file, loaded));
            } else {
                thread::sleep(Duration::from_millis(50));
            }
        }
        log::info!("files: stack {}", crate::stack_left());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_folders_and_print_files() {
        let body = br##"{"result":{"dirs":[{"dirname":".thumbs"},{"dirname":"parts","modified":5}],
            "files":[{"filename":"old.gcode","modified":1,"estimated_time":3600,"filament_type":"PLA",
              "filament_weight_total":12.5,"filament_colors":["#FF8000","","#00ff00"],
              "filament_weights":[10.5,0,"2.0"],"thumbnails":[
                {"width":32,"height":32,"relative_path":".thumbs/old-32.png","size":5},
                {"width":300,"height":300,"relative_path":".thumbs/old-300.png"},
                {"width":160,"height":160,"relative_path":".thumbs/old-160.png"}]},
            {"filename":"notes.txt","modified":9},{"filename":"New.GCODE","modified":7,
             "thumbnails":null,"filament_type":"[\"PLA\", \"PETG\"]"},{"filename":"two.gcode",
             "filament_type":["ASA","TPU"],"modified":2},{"filename":"caf\u00e9.g","modified":3}],"disk_usage":{}}}"##;
        let mut listing = parse("box", body, 120).unwrap();
        listing.sort(false);
        let paths: Vec<_> = listing
            .items
            .iter()
            .map(|item| listing.path(item))
            .collect();
        assert_eq!(
            paths,
            [
                "box/parts",
                "box/New.GCODE",
                "box/café.g",
                "box/two.gcode",
                "box/old.gcode"
            ]
        );
        let old = listing.items[4];
        assert_eq!((old.seconds, listing.filament(&old)), (Some(3600.0), "PLA"));
        let tools = [(0, 0xFF8000), (2, 0x00FF00)].map(|(index, color)| Tool { index, color });
        assert_eq!(listing.tools(&old), tools);
        assert!(listing.tools(&listing.items[1]).is_empty());
        assert_eq!(listing.filament(&listing.items[1]), "PLA;PETG");
        assert_eq!(listing.filament(&listing.items[3]), "ASA;TPU");
        assert_eq!(
            listing.picture(&old),
            Some(Entry::new(160, 160, ".thumbs/old-160.png".into()))
        );
        let large = parse("", body, 400).unwrap();
        let picture = large.items.iter().find_map(|item| large.picture(item));
        assert_eq!(
            picture,
            Some(Entry::new(300, 300, ".thumbs/old-300.png".into()))
        );
        listing.sort(true);
        let names: Vec<_> = listing
            .items
            .iter()
            .map(|item| listing.shown_name(item))
            .collect();
        assert_eq!(names, ["parts", "café", "New", "old", "two"]);
        assert!(parse("", b"<html>", 120).is_err());
    }

    #[test]
    fn reads_an_answer() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            for answer in [
                "HTTP/1.1 200 OK\r\n\r\n{\"a\":1}",
                "HTTP/1.1 404 Not Found\r\n\r\n",
            ] {
                let mut stream = listener.accept().unwrap().0;
                let _ = stream.read(&mut [0; 512]).unwrap();
                stream.write_all(answer.as_bytes()).unwrap();
            }
        });
        let endpoint = Endpoint::parse(&format!("127.0.0.1:{port}")).unwrap();
        assert_eq!(get(&endpoint, "x").unwrap(), b"{\"a\":1}");
        assert_eq!(get(&endpoint, "x").unwrap_err(), "HTTP 404");
        server.join().unwrap();
    }
}
