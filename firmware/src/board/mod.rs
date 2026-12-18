//! What differs between boards. A board needs an ESP32 with Wi-Fi and PSRAM, and a
//! touchscreen of about 320×480 pixels or more. To add one:
//!
//! 1. Copy `wt32_sc01_plus.rs`, change the pins, panel and touch controller, and add it
//!    below. It has to provide `NAME`, `PANEL`, `TouchChip` and `start`. Drivers for
//!    other chips go to `src/drivers`.
//! 2. Add a feature with its name to `Cargo.toml`.
//! 3. Copy `boards/wt32-sc01-plus` and adapt the flash size, PSRAM and partitions.
//! 4. If the chip or those files differ, put the changed lines of `.cargo/config.toml`
//!    into `boards/<name>/config.toml`.
//!
//! Then build it with:
//!
//! ```sh
//! cargo run --release --no-default-features --features <name> --config boards/<name>/config.toml
//! ```

use crate::{
    drivers::{backlight::Backlight, panel::Display},
    touch::Touch,
};
use esp_idf_svc::hal::modem::Modem;
use moondash_esp_app::settings::CameraRates;

#[cfg(feature = "wt32-sc01-plus")]
mod wt32_sc01_plus;
#[cfg(feature = "wt32-sc01-plus")]
pub use wt32_sc01_plus::{NAME, PANEL, TouchChip, start};

#[cfg(not(feature = "wt32-sc01-plus"))]
compile_error!("choose a board with --features, such as wt32-sc01-plus");

/// Camera pictures per second the chip manages. Each takes about 160 ms to fetch and
/// 400 ms to decode on the ESP32-S3, which also keeps its second core busy then.
#[cfg(esp32s3)]
pub const CAMERA_RATES: CameraRates = CameraRates { default: 1, max: 2 };
/// Other chips haven't been measured; one picture a second is the safe guess.
#[cfg(not(esp32s3))]
pub const CAMERA_RATES: CameraRates = CameraRates { default: 1, max: 1 };

/// The parts of a board once it has started.
pub struct Parts {
    pub display: Display,
    pub touch: Touch<TouchChip>,
    pub backlight: Backlight,
    pub modem: Modem<'static>,
}
