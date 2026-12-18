//! Everything that doesn't depend on the hardware: the UI, its state and the
//! Moonraker client. The firmware and the desktop simulator both use it.

pub mod camera;
pub mod controller;
pub mod discover;
pub mod files;
pub mod jpeg;
pub mod locale;
pub mod moonraker;
pub mod printer;
pub mod settings;
pub mod simulation;
pub mod state;
mod thumbnail;
pub mod update;
pub mod view;

slint::include_modules!();

/// The least stack the current thread ever had left, where the system tells.
pub(crate) fn stack_left() -> usize {
    #[cfg(target_os = "espidf")]
    {
        unsafe extern "C" {
            fn uxTaskGetStackHighWaterMark(task: *mut std::ffi::c_void) -> u32;
        }
        // SAFETY: null means the current task, and this only reads a counter.
        unsafe { uxTaskGetStackHighWaterMark(std::ptr::null_mut()) as usize }
    }
    #[cfg(not(target_os = "espidf"))]
    usize::MAX
}
