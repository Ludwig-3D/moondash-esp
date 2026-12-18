//! Panels with the usual MIPI commands, such as ST7796, ST7789 or ILI9488. The bus can be
//! anything that ESP-IDF has a panel IO driver for.

use esp_idf_svc::{
    hal::delay::FreeRtos,
    sys::{self, EspError, esp},
};
use moondash_esp_app::settings::Rotation;
use slint::platform::software_renderer::{LineBufferProvider, Rgb565Pixel};
use std::{ops::Range, slice};

/// Panel setup: command, parameters, and how many milliseconds to wait afterwards.
pub type Setup = [(i32, &'static [u8], u32)];

const COLUMNS: i32 = 0x2a;
const ROWS: i32 = 0x2b;
const WRITE_PIXELS: i32 = 0x2c;
const MEMORY_ACCESS: i32 = 0x36;

pub struct Display {
    io: sys::esp_lcd_panel_io_handle_t,
    /// Parameters of the memory access command for 0°, 90°, 180° and 270°.
    turns: [u8; 4],
    /// One line is drawn while the other is being sent.
    lines: [*mut Rgb565Pixel; 2],
    next: usize,
    error: Option<EspError>,
}

impl Display {
    /// `longest` is the panel's longer side in pixels.
    pub fn new(
        io: sys::esp_lcd_panel_io_handle_t,
        longest: usize,
        setup: &Setup,
        turns: [u8; 4],
    ) -> Result<Self, EspError> {
        let display = Self {
            io,
            turns,
            lines: [allocate_line(longest)?, allocate_line(longest)?],
            next: 0,
            error: None,
        };
        for (command, parameters, delay) in setup {
            display.command(*command, parameters)?;
            if *delay > 0 {
                FreeRtos::delay_ms(*delay);
            }
        }
        Ok(display)
    }

    /// Everything has to be drawn again afterwards.
    pub fn rotate(&mut self, rotation: Rotation) -> Result<(), EspError> {
        self.command(MEMORY_ACCESS, &[self.turns[rotation.quarters()]])
    }

    /// The first error since the last call, if a line could not be sent.
    pub fn take_error(&mut self) -> Option<EspError> {
        self.error.take()
    }

    fn command(&self, command: i32, parameters: &[u8]) -> Result<(), EspError> {
        // SAFETY: the driver finishes reading the parameters before it returns.
        esp!(unsafe {
            sys::esp_lcd_panel_io_tx_param(
                self.io,
                command,
                parameters.as_ptr().cast(),
                parameters.len(),
            )
        })
    }

    fn send(
        &self,
        line: usize,
        range: &Range<usize>,
        pixels: *const Rgb565Pixel,
    ) -> Result<(), EspError> {
        // Sending a command first waits until earlier pixels are out, which frees the
        // other line buffer.
        self.command(COLUMNS, &span(range.start, range.end - 1))?;
        self.command(ROWS, &span(line, line))?;
        // SAFETY: the buffer holds `range.len()` pixels and isn't written again until
        // the next `command` has waited for this transfer.
        esp!(unsafe {
            sys::esp_lcd_panel_io_tx_color(
                self.io,
                WRITE_PIXELS,
                pixels.cast(),
                range.len() * size_of::<Rgb565Pixel>(),
            )
        })
    }
}

impl LineBufferProvider for &mut Display {
    type TargetPixel = Rgb565Pixel;

    fn process_line(
        &mut self,
        line: usize,
        range: Range<usize>,
        render: impl FnOnce(&mut [Rgb565Pixel]),
    ) {
        let pixels = self.lines[self.next];
        // SAFETY: both buffers are as long as the longest line, owned by the display. Only
        // the other one can still be in use by the hardware.
        render(unsafe { slice::from_raw_parts_mut(pixels, range.len()) });
        if let Err(error) = self.send(line, &range, pixels) {
            self.error.get_or_insert(error);
        }
        self.next ^= 1;
    }
}

fn span(first: usize, last: usize) -> [u8; 4] {
    let [a, b] = (first as u16).to_be_bytes();
    let [c, d] = (last as u16).to_be_bytes();
    [a, b, c, d]
}

fn allocate_line(pixels: usize) -> Result<*mut Rgb565Pixel, EspError> {
    // SAFETY: plain zeroed allocation, checked below and never freed.
    let line = unsafe {
        sys::heap_caps_aligned_calloc(
            64,
            1,
            pixels * size_of::<Rgb565Pixel>(),
            sys::MALLOC_CAP_DMA | sys::MALLOC_CAP_INTERNAL,
        )
    };
    if line.is_null() {
        return Err(EspError::from_infallible::<{ sys::ESP_ERR_NO_MEM }>());
    }
    Ok(line.cast())
}
