//! A JPEG decoder for small displays. It calculates a half, quarter or eighth of the
//! size directly, which is much faster than decoding everything and scaling it down.
//! Baseline pictures only, as cameras send them.

use crate::camera::Canvas;

/// Order in which a block's 64 values are stored.
#[rustfmt::skip]
const ZIGZAG: [u8; 64] = [
     0,  1,  8, 16,  9,  2,  3, 10, 17, 24, 32, 25, 18, 11,  4,  5,
    12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13,  6,  7, 14, 21, 28,
    35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51,
    58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];
const LOOKUP_BITS: u32 = 9;
const TRUNCATED: &str = "the picture is incomplete";
const INVALID: &str = "the picture is damaged";

struct Huffman {
    /// Length and symbol for every start of up to 9 bits; 0 means a longer code.
    lookup: [u16; 1 << LOOKUP_BITS],
    /// For each length: the first code after it, aligned to 16 bits.
    limits: [u32; 18],
    offsets: [i32; 17],
    symbols: [u8; 256],
}

impl Huffman {
    fn new(counts: &[u8; 16], values: &[u8]) -> Result<Self, &'static str> {
        let mut table = Self {
            lookup: [0; 1 << LOOKUP_BITS],
            limits: [0; 18],
            offsets: [0; 17],
            symbols: [0; 256],
        };
        table
            .symbols
            .get_mut(..values.len())
            .ok_or(INVALID)?
            .copy_from_slice(values);
        let mut code = 0u32;
        let mut index = 0usize;
        for length in 1..=16u32 {
            table.offsets[length as usize] = index as i32 - code as i32;
            for _ in 0..counts[length as usize - 1] {
                if code >= 1 << length {
                    return Err(INVALID);
                }
                if length <= LOOKUP_BITS {
                    let first = (code << (LOOKUP_BITS - length)) as usize;
                    let entry = (length as u16) << 8 | u16::from(values[index]);
                    table.lookup[first..first + (1 << (LOOKUP_BITS - length))].fill(entry);
                }
                code += 1;
                index += 1;
            }
            table.limits[length as usize] = code << (16 - length);
            code <<= 1;
        }
        table.limits[17] = u32::MAX;
        Ok(table)
    }
}

/// Streams often leave out the tables everybody uses (ITU-T T.81, annex K).
fn standard_tables() -> Result<[[Option<Box<Huffman>>; 4]; 2], &'static str> {
    const DC: [u8; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
    const DC_COUNTS: [[u8; 16]; 2] = [
        [0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0],
        [0, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0],
    ];
    const AC_COUNTS: [[u8; 16]; 2] = [
        [0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4, 4, 0, 0, 1, 0x7d],
        [0, 2, 1, 2, 4, 4, 3, 4, 7, 5, 4, 4, 0, 1, 2, 0x77],
    ];
    #[rustfmt::skip]
    const AC: [[u8; 162]; 2] = [[
        0x01,0x02,0x03,0x00,0x04,0x11,0x05,0x12,0x21,0x31,0x41,0x06,0x13,0x51,0x61,0x07,
        0x22,0x71,0x14,0x32,0x81,0x91,0xa1,0x08,0x23,0x42,0xb1,0xc1,0x15,0x52,0xd1,0xf0,
        0x24,0x33,0x62,0x72,0x82,0x09,0x0a,0x16,0x17,0x18,0x19,0x1a,0x25,0x26,0x27,0x28,
        0x29,0x2a,0x34,0x35,0x36,0x37,0x38,0x39,0x3a,0x43,0x44,0x45,0x46,0x47,0x48,0x49,
        0x4a,0x53,0x54,0x55,0x56,0x57,0x58,0x59,0x5a,0x63,0x64,0x65,0x66,0x67,0x68,0x69,
        0x6a,0x73,0x74,0x75,0x76,0x77,0x78,0x79,0x7a,0x83,0x84,0x85,0x86,0x87,0x88,0x89,
        0x8a,0x92,0x93,0x94,0x95,0x96,0x97,0x98,0x99,0x9a,0xa2,0xa3,0xa4,0xa5,0xa6,0xa7,
        0xa8,0xa9,0xaa,0xb2,0xb3,0xb4,0xb5,0xb6,0xb7,0xb8,0xb9,0xba,0xc2,0xc3,0xc4,0xc5,
        0xc6,0xc7,0xc8,0xc9,0xca,0xd2,0xd3,0xd4,0xd5,0xd6,0xd7,0xd8,0xd9,0xda,0xe1,0xe2,
        0xe3,0xe4,0xe5,0xe6,0xe7,0xe8,0xe9,0xea,0xf1,0xf2,0xf3,0xf4,0xf5,0xf6,0xf7,0xf8,
        0xf9,0xfa,
    ], [
        0x00,0x01,0x02,0x03,0x11,0x04,0x05,0x21,0x31,0x06,0x12,0x41,0x51,0x07,0x61,0x71,
        0x13,0x22,0x32,0x81,0x08,0x14,0x42,0x91,0xa1,0xb1,0xc1,0x09,0x23,0x33,0x52,0xf0,
        0x15,0x62,0x72,0xd1,0x0a,0x16,0x24,0x34,0xe1,0x25,0xf1,0x17,0x18,0x19,0x1a,0x26,
        0x27,0x28,0x29,0x2a,0x35,0x36,0x37,0x38,0x39,0x3a,0x43,0x44,0x45,0x46,0x47,0x48,
        0x49,0x4a,0x53,0x54,0x55,0x56,0x57,0x58,0x59,0x5a,0x63,0x64,0x65,0x66,0x67,0x68,
        0x69,0x6a,0x73,0x74,0x75,0x76,0x77,0x78,0x79,0x7a,0x82,0x83,0x84,0x85,0x86,0x87,
        0x88,0x89,0x8a,0x92,0x93,0x94,0x95,0x96,0x97,0x98,0x99,0x9a,0xa2,0xa3,0xa4,0xa5,
        0xa6,0xa7,0xa8,0xa9,0xaa,0xb2,0xb3,0xb4,0xb5,0xb6,0xb7,0xb8,0xb9,0xba,0xc2,0xc3,
        0xc4,0xc5,0xc6,0xc7,0xc8,0xc9,0xca,0xd2,0xd3,0xd4,0xd5,0xd6,0xd7,0xd8,0xd9,0xda,
        0xe2,0xe3,0xe4,0xe5,0xe6,0xe7,0xe8,0xe9,0xea,0xf2,0xf3,0xf4,0xf5,0xf6,0xf7,0xf8,
        0xf9,0xfa,
    ]];
    let table = |counts, values| Huffman::new(counts, values).map(|table| Some(Box::new(table)));
    Ok([
        [
            table(&DC_COUNTS[0], &DC)?,
            table(&DC_COUNTS[1], &DC)?,
            None,
            None,
        ],
        [
            table(&AC_COUNTS[0], &AC[0])?,
            table(&AC_COUNTS[1], &AC[1])?,
            None,
            None,
        ],
    ])
}

struct Bits<'a> {
    data: &'a [u8],
    at: usize,
    /// The next bits, starting at the top.
    buffer: u32,
    count: u32,
    /// Bits made up after the end of the data.
    missing: u32,
}

impl Bits<'_> {
    /// Makes sure that at least 25 bits are in the buffer.
    #[inline]
    fn fill(&mut self) {
        while self.count <= 24 {
            let byte = match self.data.get(self.at) {
                Some(0xff) => {
                    if self.data.get(self.at + 1) == Some(&0) {
                        self.at += 2;
                        0xff
                    } else {
                        // A marker; whoever finishes this part handles it.
                        self.missing += 8;
                        0
                    }
                }
                Some(byte) => {
                    self.at += 1;
                    *byte
                }
                None => {
                    self.missing += 8;
                    0
                }
            };
            self.buffer |= u32::from(byte) << (24 - self.count);
            self.count += 8;
        }
    }

    #[inline]
    fn skip(&mut self, count: u32) {
        self.buffer <<= count;
        self.count -= count;
    }

    #[inline]
    fn symbol(&mut self, table: &Huffman) -> Result<u8, &'static str> {
        self.fill();
        let entry = table.lookup[(self.buffer >> (32 - LOOKUP_BITS)) as usize];
        if entry != 0 {
            self.skip(u32::from(entry >> 8));
            return Ok(entry as u8);
        }
        let code = self.buffer >> 16;
        let length = (LOOKUP_BITS as usize + 1..=17)
            .find(|length| code < table.limits[*length])
            .unwrap_or(17);
        if length > 16 {
            return Err(INVALID);
        }
        let index = (code >> (16 - length)) as i32 + table.offsets[length];
        self.skip(length as u32);
        table.symbols.get(index as usize).copied().ok_or(INVALID)
    }

    /// A signed value of `size` bits, at most 16.
    #[inline]
    fn value(&mut self, size: u32) -> i32 {
        if size == 0 {
            return 0;
        }
        self.fill();
        let value = (self.buffer >> (32 - size)) as i32;
        self.skip(size);
        if value < 1 << (size - 1) {
            value - (1 << size) + 1
        } else {
            value
        }
    }

    /// Continues after a restart marker.
    fn restart(&mut self) -> Result<(), &'static str> {
        self.buffer = 0;
        self.count = 0;
        self.missing = 0;
        while let Some(rest) = self.data.get(self.at..self.at + 2) {
            if rest[0] == 0xff && (0xd0..=0xd7).contains(&rest[1]) {
                self.at += 2;
                return Ok(());
            }
            self.at += 1;
        }
        Err(TRUNCATED)
    }
}

#[derive(Clone, Copy, Default)]
struct Component {
    id: u8,
    /// Blocks per unit in both directions.
    across: usize,
    down: usize,
    quantization: usize,
    dc_table: usize,
    ac_table: usize,
    previous: i32,
    /// Pixels per block in each direction after scaling.
    edge: usize,
}

/// Turns the lowest `N` × `N` frequencies of a block into `N` × `N` pixels.
fn transform<const N: usize>(
    factors: &[[i32; 8]; 8],
    block: &[i32; 64],
    highest: (usize, usize),
    output: &mut [u8],
    stride: usize,
) {
    let (columns, rows) = (highest.0 + 1, highest.1 + 1);
    let mut halfway = [[0i32; 8]; 8];
    for (y, line) in halfway.iter_mut().enumerate().take(N) {
        for (x, value) in line.iter_mut().enumerate().take(columns) {
            let sum: i32 = (0..rows).map(|v| factors[y][v] * block[v * 8 + x]).sum();
            *value = (sum + 256) >> 9;
        }
    }
    for (line, output) in halfway.iter().zip(output.chunks_mut(stride)).take(N) {
        for (factors, output) in factors.iter().zip(output).take(N) {
            let sum: i32 = (0..columns).map(|u| factors[u] * line[u]).sum();
            *output = (((sum + (1 << 14)) >> 15) + 128).clamp(0, 255) as u8;
        }
    }
}

fn be16(data: &[u8], at: usize) -> Result<usize, &'static str> {
    match data.get(at..at + 2) {
        Some(bytes) => Ok(usize::from(bytes[0]) << 8 | usize::from(bytes[1])),
        None => Err(TRUNCATED),
    }
}

/// Draws the picture onto the canvas.
pub fn decode(data: &[u8], canvas: &mut Canvas) -> Result<(), &'static str> {
    let mut quantization = [[0i32; 64]; 4];
    let mut tables = standard_tables()?;
    let mut components = [Component::default(); 3];
    let mut count = 0;
    let mut size = (0, 0);
    let mut interval = 0;
    if !data.starts_with(&[0xff, 0xd8]) {
        return Err("not a JPEG");
    }
    let mut at = 2;
    loop {
        if *data.get(at).ok_or(TRUNCATED)? != 0xff {
            return Err(INVALID);
        }
        let marker = *data.get(at + 1).ok_or(TRUNCATED)?;
        if marker == 0xff {
            at += 1;
            continue;
        }
        let length = be16(data, at + 2)?;
        let mut segment = data.get(at + 4..at + 2 + length.max(2)).ok_or(TRUNCATED)?;
        at += 2 + length.max(2);
        match marker {
            0xdb => {
                while let Some((head, rest)) = segment.split_first() {
                    let wide = head >> 4 != 0;
                    let used = if wide { 128 } else { 64 };
                    let table = quantization
                        .get_mut(usize::from(head & 15))
                        .ok_or(INVALID)?;
                    let values = rest.get(..used).ok_or(TRUNCATED)?;
                    for (index, value) in table.iter_mut().enumerate() {
                        *value = if wide {
                            be16(values, index * 2)? as i32
                        } else {
                            values[index].into()
                        };
                    }
                    segment = &rest[used..];
                }
            }
            0xc4 => {
                while let Some((head, rest)) = segment.split_first() {
                    let counts: &[u8; 16] = rest.first_chunk().ok_or(TRUNCATED)?;
                    let used: usize = counts.iter().map(|count| usize::from(*count)).sum();
                    let values = rest.get(16..16 + used).ok_or(TRUNCATED)?;
                    *tables
                        .get_mut(usize::from(head >> 4))
                        .and_then(|tables| tables.get_mut(usize::from(head & 15)))
                        .ok_or(INVALID)? = Some(Box::new(Huffman::new(counts, values)?));
                    segment = &rest[16 + used..];
                }
            }
            0xc0 | 0xc1 => {
                if segment.first() != Some(&8) {
                    return Err("only 8-bit pictures are supported");
                }
                size = (be16(segment, 3)?, be16(segment, 1)?);
                count = usize::from(*segment.get(5).ok_or(TRUNCATED)?);
                if !matches!(count, 1 | 3) || size.0 == 0 || size.1 == 0 {
                    return Err("only color and gray pictures are supported");
                }
                for (index, component) in components.iter_mut().take(count).enumerate() {
                    let entry = segment.get(6 + index * 3..9 + index * 3).ok_or(TRUNCATED)?;
                    *component = Component {
                        id: entry[0],
                        // The layout of a single component has no meaning.
                        across: if count == 1 {
                            1
                        } else {
                            (entry[1] >> 4).into()
                        },
                        down: if count == 1 {
                            1
                        } else {
                            (entry[1] & 15).into()
                        },
                        quantization: entry[2].into(),
                        ..Default::default()
                    };
                    if !matches!(component.across, 1 | 2)
                        || !matches!(component.down, 1 | 2)
                        || component.quantization > 3
                    {
                        return Err("this kind of color sampling isn't supported");
                    }
                }
            }
            0xc2..=0xcf => return Err("only baseline pictures are supported"),
            0xdd => interval = be16(segment, 0)?,
            0xda => {
                if count == 0 || segment.first() != Some(&(count as u8)) {
                    return Err("pictures in several passes aren't supported");
                }
                for index in 0..count {
                    let entry = segment.get(1 + index * 2..3 + index * 2).ok_or(TRUNCATED)?;
                    let component = components[..count]
                        .iter_mut()
                        .find(|component| component.id == entry[0])
                        .ok_or(INVALID)?;
                    component.dc_table = (entry[1] >> 4).into();
                    component.ac_table = (entry[1] & 15).into();
                }
                break;
            }
            0xd9 => return Err(TRUNCATED),
            _ => {}
        }
    }

    let halvings = canvas.begin(size.0 as u32, size.1 as u32);
    let mut scan = Scan {
        bits: Bits {
            data,
            at,
            buffer: 0,
            count: 0,
            missing: 0,
        },
        quantization: &quantization,
        tables: &tables,
        factors: [[[0; 8]; 8]; 4],
    };
    let components = &mut components[..count];
    let (across, down) = largest(components);
    let edge = 8 >> halvings;
    for component in &mut *components {
        // Colors often have half the resolution. Scaling them less makes up for it.
        let halved = component.across < across && component.down < down;
        component.edge = if halved && edge < 8 { edge * 2 } else { edge };
    }
    for (halvings, factors) in scan.factors.iter_mut().enumerate() {
        let edge = 8 >> halvings;
        for (y, line) in factors.iter_mut().enumerate().take(edge) {
            for (frequency, factor) in line.iter_mut().enumerate().take(edge) {
                let angle = (2 * y + 1) as f32 * frequency as f32 * std::f32::consts::PI
                    / (2 * edge) as f32;
                let weight = if frequency == 0 {
                    std::f32::consts::FRAC_1_SQRT_2
                } else {
                    1.0
                };
                *factor = (0.5 * weight * angle.cos() * 4096.0).round() as i32;
            }
        }
    }
    scan.run(components, size, edge, interval, canvas)
}

/// The most blocks per unit in both directions.
fn largest(components: &[Component]) -> (usize, usize) {
    (
        components.iter().map(|c| c.across).max().unwrap_or(1),
        components.iter().map(|c| c.down).max().unwrap_or(1),
    )
}

struct Scan<'a> {
    bits: Bits<'a>,
    quantization: &'a [[i32; 64]; 4],
    tables: &'a [[Option<Box<Huffman>>; 4]; 2],
    /// For 8, 4, 2 and 1 pixels per block.
    factors: [[[i32; 8]; 8]; 4],
}

impl Scan<'_> {
    fn run(
        &mut self,
        components: &mut [Component],
        size: (usize, usize),
        edge: usize,
        interval: usize,
        canvas: &mut Canvas,
    ) -> Result<(), &'static str> {
        let (across, down) = largest(components);
        let (width, height) = (across * edge, down * edge);
        let columns = size.0.div_ceil(across * 8);
        let rows = size.1.div_ceil(down * 8);
        // Components always fill the top left of their 16 × 16 plane.
        let mut planes = [[128u8; 256]; 3];
        let mut pixels = [0u8; 256 * 3];
        for unit in 0..columns * rows {
            if interval > 0 && unit > 0 && unit % interval == 0 {
                self.bits.restart()?;
                for component in components.iter_mut() {
                    component.previous = 0;
                }
            }
            for (component, plane) in components.iter_mut().zip(&mut planes) {
                for block in 0..component.across * component.down {
                    let (x, y) = (block % component.across, block / component.across);
                    let output = &mut plane[(y * 16 + x) * component.edge..];
                    self.block(component, output)?;
                }
            }
            // The buffer may hold made-up bits, but using them up means data is missing.
            if self.bits.missing > self.bits.count + 7 {
                return Err(TRUNCATED);
            }
            let pixels = &mut pixels[..width * height * 3];
            let [luma, blue, red] = &planes;
            if let [first, second, third] = &*components {
                let shift = |whole: usize, blocks: usize, part: &Component| {
                    usize::from(blocks * part.edge < whole)
                };
                let (luma_x, luma_y) = (
                    shift(width, first.across, first),
                    shift(height, first.down, first),
                );
                let (blue_x, blue_y) = (
                    shift(width, second.across, second),
                    shift(height, second.down, second),
                );
                let (red_x, red_y) = (
                    shift(width, third.across, third),
                    shift(height, third.down, third),
                );
                for (y, line) in pixels.chunks_exact_mut(width * 3).enumerate() {
                    let luma = &luma[(y >> luma_y) * 16..][..16];
                    let blue = &blue[(y >> blue_y) * 16..][..16];
                    let red = &red[(y >> red_y) * 16..][..16];
                    for (x, pixel) in line.as_chunks_mut::<3>().0.iter_mut().enumerate() {
                        let y = (i32::from(luma[(x >> luma_x) & 15]) << 12) + 2048;
                        let b = i32::from(blue[(x >> blue_x) & 15]) - 128;
                        let r = i32::from(red[(x >> red_x) & 15]) - 128;
                        pixel[0] = ((y + 5743 * r) >> 12).clamp(0, 255) as u8;
                        pixel[1] = ((y - 1410 * b - 2925 * r) >> 12).clamp(0, 255) as u8;
                        pixel[2] = ((y + 7258 * b) >> 12).clamp(0, 255) as u8;
                    }
                }
            } else {
                for (y, line) in pixels.chunks_exact_mut(width * 3).enumerate() {
                    for (x, pixel) in line.as_chunks_mut::<3>().0.iter_mut().enumerate() {
                        pixel.fill(luma[y * 16 + x]);
                    }
                }
            }
            canvas.block(
                unit % columns * width,
                unit / columns * height,
                width,
                pixels,
            );
        }
        Ok(())
    }

    fn block(&mut self, component: &mut Component, output: &mut [u8]) -> Result<(), &'static str> {
        let table = |kind: usize, index: usize| {
            self.tables[kind]
                .get(index)
                .and_then(Option::as_deref)
                .ok_or(INVALID)
        };
        let dc = table(0, component.dc_table)?;
        let ac = table(1, component.ac_table)?;
        let quantization = &self.quantization[component.quantization];
        let bits = &mut self.bits;
        let edge = component.edge;

        let size = u32::from(bits.symbol(dc)?);
        if size > 15 {
            return Err(INVALID);
        }
        // The limits keep damaged data from overflowing the transform.
        component.previous = (component.previous + bits.value(size)).clamp(-32_768, 32_767);
        let mut values = [0i32; 64];
        values[0] = (component.previous * quantization[0]).clamp(-8192, 8192);
        let mut highest = (0, 0);
        let mut index = 1;
        while index < 64 {
            let symbol = bits.symbol(ac)?;
            let (zeros, size) = (usize::from(symbol >> 4), u32::from(symbol & 15));
            if size == 0 {
                if zeros < 15 {
                    break;
                }
                index += 16;
                continue;
            }
            index += zeros;
            let value = bits.value(size);
            let Some(place) = ZIGZAG.get(index) else {
                return Err(INVALID);
            };
            let place = usize::from(*place);
            let (x, y) = (place % 8, place / 8);
            if x < edge && y < edge {
                values[place] = (value * quantization[index]).clamp(-8192, 8192);
                highest = (highest.0.max(x), highest.1.max(y));
            }
            index += 1;
        }

        if highest == (0, 0) {
            let level = (((values[0] + 4) >> 3) + 128).clamp(0, 255) as u8;
            for line in output.chunks_mut(16).take(edge) {
                line[..edge].fill(level);
            }
            return Ok(());
        }
        let factors = &self.factors[3 - edge.ilog2() as usize];
        match edge {
            8 => transform::<8>(factors, &values, highest, output, 16),
            4 => transform::<4>(factors, &values, highest, output, 16),
            2 => transform::<2>(factors, &values, highest, output, 16),
            _ => unreachable!("a single pixel has no other frequencies"),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::camera::Turn;
    use zune_jpeg::{
        JpegDecoder,
        zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions},
    };

    // A colorful 200 × 120 picture: 4:2:0 color, 4:4:4 with restarts, and gray.
    const PICTURES: [&[u8]; 3] = [
        include_bytes!("testdata/420.jpg"),
        include_bytes!("testdata/444-restart.jpg"),
        include_bytes!("testdata/gray.jpg"),
    ];

    /// The average difference to another decoder, with its picture scaled down.
    fn difference(jpeg: &[u8], space: (u32, u32)) -> f32 {
        let mut canvas = Canvas::new(space, Turn::default());
        decode(jpeg, &mut canvas).unwrap();
        let picture = canvas.finish();
        let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGB);
        let expected = JpegDecoder::new_with_options(ZCursor::new(jpeg), options)
            .decode()
            .unwrap();
        let step = 200 / picture.width() as usize;
        let mut total = 0.0;
        for (index, pixel) in picture.as_slice().iter().enumerate() {
            let (x, y) = (
                index % picture.width() as usize,
                index / picture.width() as usize,
            );
            for (channel, value) in [pixel.r, pixel.g, pixel.b].into_iter().enumerate() {
                let mut sum = 0.0;
                for dy in 0..step {
                    for dx in 0..step {
                        let at = (y * step + dy) * 200 + x * step + dx;
                        sum += f32::from(expected[at * 3 + channel]);
                    }
                }
                total += (f32::from(value) - sum / (step * step) as f32).abs();
            }
        }
        total / (picture.as_slice().len() * 3) as f32
    }

    #[test]
    fn matches_another_decoder_at_every_size() {
        for (index, jpeg) in PICTURES.iter().enumerate() {
            for space in [(200, 120), (100, 60), (50, 30), (25, 15)] {
                let difference = difference(jpeg, space);
                assert!(
                    difference < 3.0,
                    "picture {index} at {space:?}: {difference}"
                );
            }
        }
    }

    #[test]
    fn survives_damaged_pictures() {
        for jpeg in PICTURES {
            let try_decode = |data: &[u8]| {
                let mut canvas = Canvas::new((100, 60), Turn::default());
                decode(data, &mut canvas)
            };
            for length in (0..jpeg.len()).step_by(37) {
                assert!(length + 40 > jpeg.len() || try_decode(&jpeg[..length]).is_err());
            }
            for seed in 0..3000usize {
                let mut data = jpeg.to_vec();
                for step in 1..4 {
                    let at = seed * 7919 * step % data.len();
                    data[at] = (seed * 31 + step * 97) as u8;
                }
                let _ = try_decode(&data);
            }
        }
        assert!(decode(b"<html>", &mut Canvas::new((9, 9), Turn::default())).is_err());
    }
}
