//! FT6336U touch controller.

use crate::display::{HEIGHT, WIDTH};
use esp_idf_svc::{
    hal::{
        delay::TickType,
        gpio::{Gpio5, Gpio6},
        i2c::{I2C0, I2cConfig, I2cDriver},
        units::FromValueType,
    },
    sys::{self, EspError},
};
use slint::{
    LogicalPosition,
    platform::{PointerEventButton, WindowEvent},
};

const ADDRESS: u8 = 0x38;
const TOUCH_COUNT: u8 = 0x02;
/// After so many failures in a row the bus is taken to be stuck.
const RESTART_AFTER: u32 = 5;

pub struct Touch {
    i2c: Option<I2cDriver<'static>>,
    failures: u32,
    pressed: Option<LogicalPosition>,
}

impl Touch {
    pub fn new(
        _bus: I2C0<'static>,
        _data: Gpio6<'static>,
        _clock: Gpio5<'static>,
    ) -> Result<Self, EspError> {
        Ok(Self {
            i2c: Some(open()?),
            failures: 0,
            pressed: None,
        })
    }

    /// The change since the last call, if any.
    pub fn poll(&mut self) -> Result<Option<WindowEvent>, EspError> {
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
                self.i2c = Some(open()?);
            }
            return Err(error);
        }
        self.failures = 0;
        let position = matches!(data[0] & 0x0f, 1 | 2).then(|| {
            // The controller reports portrait coordinates.
            let x = usize::from(u16::from_be_bytes([data[1] & 0x0f, data[2]]));
            let y = usize::from(u16::from_be_bytes([data[3] & 0x0f, data[4]]));
            LogicalPosition::new(
                y.min(WIDTH - 1) as f32,
                (HEIGHT - 1).saturating_sub(x) as f32,
            )
        });
        let button = PointerEventButton::Left;
        let event = match (self.pressed, position) {
            (None, Some(position)) => Some(WindowEvent::PointerPressed { position, button }),
            (Some(previous), Some(position)) if previous != position => {
                Some(WindowEvent::PointerMoved { position })
            }
            (Some(position), None) => Some(WindowEvent::PointerReleased { position, button }),
            _ => None,
        };
        self.pressed = position;
        Ok(event)
    }
}

fn open() -> Result<I2cDriver<'static>, EspError> {
    // SAFETY: `Touch::new` takes these over, and only one driver exists at a time.
    let (bus, data, clock) = unsafe { (I2C0::steal(), Gpio6::steal(), Gpio5::steal()) };
    I2cDriver::new(
        bus,
        data,
        clock,
        &I2cConfig::new().baudrate(400.kHz().into()),
    )
}
