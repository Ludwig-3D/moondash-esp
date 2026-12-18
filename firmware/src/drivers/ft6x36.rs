//! Touch controllers of the FT6x36 family, such as the FT6336U and FT6236.

use crate::touch::TouchDriver;
use esp_idf_svc::{
    hal::{
        delay::TickType,
        gpio::AnyIOPin,
        i2c::{I2C0, I2cConfig, I2cDriver},
        units::FromValueType,
    },
    sys::{self, EspError},
};

const ADDRESS: u8 = 0x38;
const TOUCH_COUNT: u8 = 0x02;
/// After so many failures in a row the bus is taken to be stuck.
const RESTART_AFTER: u32 = 5;

pub struct Ft6x36 {
    i2c: Option<I2cDriver<'static>>,
    data: u8,
    clock: u8,
    failures: u32,
}

impl Ft6x36 {
    /// The pins are GPIO numbers that nothing else may use.
    pub fn new(_bus: I2C0<'static>, data: u8, clock: u8) -> Result<Self, EspError> {
        Ok(Self {
            i2c: Some(open(data, clock)?),
            data,
            clock,
            failures: 0,
        })
    }
}

impl TouchDriver for Ft6x36 {
    fn read(&mut self) -> Result<Option<(u16, u16)>, EspError> {
        let mut data = [0; 5];
        let result = match &mut self.i2c {
            Some(i2c) => i2c.write_read(
                ADDRESS,
                &[TOUCH_COUNT],
                &mut data,
                TickType::new_millis(20).ticks(),
            ),
            None => Err(EspError::from_infallible::<{ sys::ESP_ERR_INVALID_STATE }>()),
        };
        if let Err(error) = result {
            self.failures += 1;
            if self.failures.is_multiple_of(RESTART_AFTER) {
                log::warn!("restarting the touch bus");
                // The old driver has to be gone before the new one can use the bus.
                self.i2c = None;
                self.i2c = Some(open(self.data, self.clock)?);
            }
            return Err(error);
        }
        self.failures = 0;
        Ok(matches!(data[0] & 0x0f, 1 | 2).then(|| {
            (
                u16::from_be_bytes([data[1] & 0x0f, data[2]]),
                u16::from_be_bytes([data[3] & 0x0f, data[4]]),
            )
        }))
    }
}

fn open(data: u8, clock: u8) -> Result<I2cDriver<'static>, EspError> {
    // SAFETY: `Ft6x36::new` takes these over, and only one driver exists at a time.
    let (bus, data, clock) =
        unsafe { (I2C0::steal(), AnyIOPin::steal(data), AnyIOPin::steal(clock)) };
    I2cDriver::new(
        bus,
        data,
        clock,
        &I2cConfig::new().baudrate(400.kHz().into()),
    )
}
