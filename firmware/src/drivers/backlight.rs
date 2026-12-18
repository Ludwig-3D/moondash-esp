//! A backlight dimmed by PWM.

use esp_idf_svc::{
    hal::{
        gpio::OutputPin,
        ledc::{CHANNEL0, LedcDriver, LedcTimerDriver, LowSpeed, TIMER0, config::TimerConfig},
        units::FromValueType,
    },
    sys::EspError,
};

pub struct Backlight {
    driver: LedcDriver<'static>,
    _timer: LedcTimerDriver<'static, LowSpeed>,
}

impl Backlight {
    /// Starts dark.
    pub fn new(
        timer: TIMER0<'static>,
        channel: CHANNEL0<'static>,
        pin: impl OutputPin + 'static,
    ) -> Result<Self, EspError> {
        let timer = LedcTimerDriver::new(timer, &TimerConfig::new().frequency(5.kHz().into()))?;
        let mut driver = LedcDriver::new(channel, &timer, pin)?;
        driver.set_duty(0)?;
        Ok(Self {
            driver,
            _timer: timer,
        })
    }

    pub fn set(&mut self, percent: u32) -> Result<(), EspError> {
        self.driver
            .set_duty(self.driver.get_max_duty() * percent / 100)
    }
}
