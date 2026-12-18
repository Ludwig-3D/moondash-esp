//! WT32-SC01 Plus: ESP32-S3, 3.5" ST7796 on an 8-bit bus, FT6336U touch.

use super::Parts;
use crate::{
    drivers::{
        backlight::Backlight,
        ft6x36::Ft6x36,
        i80,
        panel::{Display, Setup},
    },
    touch::Touch,
};
use esp_idf_svc::{
    hal::{delay::FreeRtos, peripherals::Peripherals},
    sys::{self, EspError, esp},
};

pub const NAME: &str = "WT32-SC01 Plus";
/// The panel's short and long side in pixels.
pub const PANEL: (u32, u32) = (320, 480);
pub type TouchChip = Ft6x36;

const BUS: i80::Pins<8> = i80::Pins {
    data: [9, 46, 3, 8, 18, 17, 16, 15],
    write: 47,
    command: 0,
    select: -1,
};
const PIXEL_CLOCK_HZ: u32 = 20_000_000;
/// Shared by the panel and the touch controller.
const RESET_PIN: i32 = 4;
const TOUCH_DATA: u8 = 6;
const TOUCH_CLOCK: u8 = 5;

/// The panel expects BGR; the other bits swap and mirror the axes.
const TURNS: [u8; 4] = [0x68, 0x08, 0xa8, 0xc8];

const SETUP: &Setup = &[
    (0x11, &[], 120),   // leave sleep
    (0xf0, &[0xc3], 0), // unlock the vendor commands
    (0xf0, &[0x96], 0),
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

pub fn start(peripherals: Peripherals) -> Result<Parts, EspError> {
    let pins = peripherals.pins;
    let ledc = peripherals.ledc;
    // First, so it's dark until something is drawn.
    let backlight = Backlight::new(ledc.timer0, ledc.channel0, pins.gpio45)?;
    reset()?;
    let longest = PANEL.1 as usize;
    let bus = i80::open(&BUS, PIXEL_CLOCK_HZ, longest)?;
    Ok(Parts {
        display: Display::new(bus, longest, SETUP, TURNS)?,
        touch: Touch::new(
            Ft6x36::new(peripherals.i2c0, TOUCH_DATA, TOUCH_CLOCK)?,
            PANEL,
        ),
        backlight,
        modem: peripherals.modem,
    })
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
