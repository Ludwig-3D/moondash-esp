//! ST7796 panel on an 8-bit parallel bus.

use esp_idf_svc::{
    hal::delay::FreeRtos,
    sys::{self, EspError, esp},
};
use slint::platform::software_renderer::{LineBufferProvider, Rgb565Pixel};
use std::{ops::Range, ptr, slice};

pub const WIDTH: usize = 480;
pub const HEIGHT: usize = 320;

const PIXEL_CLOCK_HZ: u32 = 20_000_000;
const DATA_PINS: [i32; 8] = [9, 46, 3, 8, 18, 17, 16, 15];
const WRITE_PIN: i32 = 47;
const COMMAND_PIN: i32 = 0;
/// Shared with the touch controller.
const RESET_PIN: i32 = 4;
const LINE_BYTES: usize = WIDTH * size_of::<Rgb565Pixel>();

const COLUMNS: i32 = 0x2a;
const ROWS: i32 = 0x2b;
const WRITE_PIXELS: i32 = 0x2c;

/// Panel setup: command, parameters, and how long to wait afterwards.
const SETUP: &[(i32, &[u8], u32)] = &[
    (0x11, &[], 120),   // leave sleep
    (0xf0, &[0xc3], 0), // unlock the vendor commands
    (0xf0, &[0x96], 0),
    (0x36, &[0x68], 0), // landscape, BGR
    (0x3a, &[0x55], 0), // 16 bits per pixel
    (0xb4, &[0x01], 0),
    (0xb6, &[0x80, 0x22, 0x3b], 0),
    (0xe8, &[0x40, 0x8a, 0x00, 0x00, 0x29, 0x19, 0xa5, 0x33], 0),
    (0xc1, &[0x06], 0),
    (0xc2, &[0xa7], 0),
    (0xc5, &[0x18], 0),
    (
        0xe0,
        &[
            0xf0, 0x09, 0x0b, 0x06, 0x04, 0x15, 0x2f, 0x54, 0x42, 0x3c, 0x17, 0x14, 0x18, 0x1b,
        ],
        0,
    ),
    (
        0xe1,
        &[
            0xe0, 0x09, 0x0b, 0x06, 0x04, 0x03, 0x2b, 0x43, 0x42, 0x3b, 0x16, 0x14, 0x17, 0x1b,
        ],
        120,
    ),
    (0xf0, &[0x3c], 0), // lock them again
    (0xf0, &[0x69], 0),
    (0x21, &[], 0), // the IPS panel needs inverted colors
    (0x29, &[], 0), // display on
];

pub struct Display {
    io: sys::esp_lcd_panel_io_handle_t,
    /// One line is drawn while the other is being sent.
    lines: [*mut Rgb565Pixel; 2],
    next: usize,
    error: Option<EspError>,
}

impl Display {
    /// Resets the panel and the touch controller. Call it once.
    pub fn new() -> Result<Self, EspError> {
        reset()?;
        let mut data_pins = [-1; sys::SOC_LCD_I80_BUS_WIDTH as usize];
        data_pins[..DATA_PINS.len()].copy_from_slice(&DATA_PINS);
        let bus_config = sys::esp_lcd_i80_bus_config_t {
            dc_gpio_num: COMMAND_PIN,
            wr_gpio_num: WRITE_PIN,
            clk_src: sys::soc_periph_lcd_clk_src_t_LCD_CLK_SRC_DEFAULT,
            data_gpio_nums: data_pins,
            bus_width: DATA_PINS.len(),
            max_transfer_bytes: LINE_BYTES,
            ..Default::default()
        };
        let mut bus = ptr::null_mut();
        // SAFETY: the configuration outlives the call, which fills in `bus`.
        esp!(unsafe { sys::esp_lcd_new_i80_bus(&bus_config, &mut bus) })?;

        let mut io_config = sys::esp_lcd_panel_io_i80_config_t {
            cs_gpio_num: -1,
            pclk_hz: PIXEL_CLOCK_HZ,
            trans_queue_depth: 2,
            lcd_cmd_bits: 8,
            lcd_param_bits: 8,
            ..Default::default()
        };
        io_config.dc_levels.set_dc_data_level(1);
        // Pixels are little-endian in memory, the panel expects the high byte first.
        io_config.flags.set_swap_color_bytes(1);
        let mut io = ptr::null_mut();
        // SAFETY: `bus` was just created and stays alive for as long as the program runs.
        esp!(unsafe { sys::esp_lcd_new_panel_io_i80(bus, &io_config, &mut io) })?;

        let display = Self {
            io,
            lines: [allocate_line()?, allocate_line()?],
            next: 0,
            error: None,
        };
        for (command, parameters, delay) in SETUP {
            display.command(*command, parameters)?;
            if *delay > 0 {
                FreeRtos::delay_ms(*delay);
            }
        }
        Ok(display)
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
        // SAFETY: both buffers are `WIDTH` initialized pixels, owned by the display. Only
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

fn allocate_line() -> Result<*mut Rgb565Pixel, EspError> {
    // SAFETY: plain zeroed allocation, checked below and never freed.
    let line = unsafe {
        sys::heap_caps_aligned_calloc(
            64,
            1,
            LINE_BYTES,
            sys::MALLOC_CAP_DMA | sys::MALLOC_CAP_INTERNAL,
        )
    };
    if line.is_null() {
        return Err(EspError::from_infallible::<{ sys::ESP_ERR_NO_MEM }>());
    }
    Ok(line.cast())
}

fn reset() -> Result<(), EspError> {
    // SAFETY: the pin belongs to the display and nothing else uses it.
    unsafe {
        esp!(sys::gpio_reset_pin(RESET_PIN))?;
        esp!(sys::gpio_set_direction(
            RESET_PIN,
            sys::gpio_mode_t_GPIO_MODE_OUTPUT
        ))?;
        esp!(sys::gpio_set_level(RESET_PIN, 0))?;
        FreeRtos::delay_ms(20);
        esp!(sys::gpio_set_level(RESET_PIN, 1))?;
    }
    // The touch controller needs longer than the panel.
    FreeRtos::delay_ms(300);
    Ok(())
}
