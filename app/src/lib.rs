//! Everything that doesn't depend on the hardware: the UI, its state and the
//! Moonraker client. The firmware and the desktop simulator both use it.

pub mod camera;
pub mod controller;
pub mod discover;
pub mod jpeg;
pub mod locale;
pub mod moonraker;
pub mod printer;
pub mod settings;
pub mod state;
pub mod view;

slint::include_modules!();
