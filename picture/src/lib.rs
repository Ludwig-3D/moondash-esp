//! Camera pictures and thumbnails: decoding JPEG straight into the size and turn they
//! are shown at. A crate of its own so that it is compiled for speed while the rest of
//! the app is compiled for size.

pub mod jpeg;

use slint::{Rgb8Pixel, SharedPixelBuffer};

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
    pub quarters: u32,
    pub flip_x: bool,
    pub flip_y: bool,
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
