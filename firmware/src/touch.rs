//! Turns what a touch controller reports into events for the UI.

use esp_idf_svc::sys::EspError;
use moondash_esp_app::settings::Rotation;
use slint::{
    LogicalPosition,
    platform::{PointerEventButton, WindowEvent},
};

pub trait TouchDriver {
    /// Where the first finger is, in pixels of the panel held upright: x along its short
    /// side and y along its long one.
    fn read(&mut self) -> Result<Option<(u16, u16)>, EspError>;
}

pub struct Touch<D> {
    driver: D,
    /// The panel's short and long side.
    panel: (u32, u32),
    rotation: Rotation,
    pressed: Option<LogicalPosition>,
}

impl<D: TouchDriver> Touch<D> {
    pub fn new(driver: D, panel: (u32, u32)) -> Self {
        Self {
            driver,
            panel,
            rotation: Rotation::default(),
            pressed: None,
        }
    }

    pub fn rotate(&mut self, rotation: Rotation) {
        self.rotation = rotation;
    }

    /// The change since the last call, if any.
    pub fn poll(&mut self) -> Result<Option<WindowEvent>, EspError> {
        let position = self.driver.read()?.map(|(x, y)| {
            let (x, y) = self.rotation.place((x.into(), y.into()), self.panel);
            LogicalPosition::new(x as f32, y as f32)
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
