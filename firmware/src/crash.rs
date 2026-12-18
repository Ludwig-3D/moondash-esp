//! Tells in the log why the board started again. A crash stays in flash until the next
//! one replaces it, so it can still be read when nobody was watching.

use esp_idf_svc::{hal::reset::ResetReason, sys};
use std::{ffi::CStr, mem::MaybeUninit};

/// Why the board started, and what is known about the last crash.
pub fn report() -> String {
    let mut text = format!("started after: {}", reason());
    if let Some(crash) = last() {
        text += &format!("; last crash: {crash}");
    }
    text
}

/// Why the board started, such as PowerOn or Panic.
pub fn reason() -> String {
    format!("{:?}", ResetReason::get())
}

/// What is known about the last crash, if one is stored.
pub fn last() -> Option<String> {
    // SAFETY: the functions fill in the buffers they are given, whose sizes are passed
    // or fixed; the summary is only read after it was written.
    unsafe {
        if sys::esp_core_dump_image_check() != sys::ESP_OK {
            return None;
        }
        let mut text = String::new();
        let mut reason = [0; 200];
        if sys::esp_core_dump_get_panic_reason(reason.as_mut_ptr(), reason.len()) == sys::ESP_OK {
            text += &CStr::from_ptr(reason.as_ptr()).to_string_lossy();
        }
        let mut summary = Box::new(MaybeUninit::<sys::esp_core_dump_summary_t>::zeroed());
        if sys::esp_core_dump_get_summary(summary.as_mut_ptr()) == sys::ESP_OK {
            let summary = summary.assume_init_ref();
            let task = CStr::from_ptr(summary.exc_task.as_ptr()).to_string_lossy();
            let build = CStr::from_ptr(summary.app_elf_sha256.as_ptr().cast()).to_string_lossy();
            let trace = &summary.exc_bt_info;
            let depth = (trace.depth as usize).min(trace.bt.len());
            text += &format!(
                " in {task} at {:#x}, cause {}, address {:#x}, called from {:x?}, build {build}",
                summary.exc_pc,
                summary.ex_info.exc_cause,
                summary.ex_info.exc_vaddr,
                &trace.bt[..depth]
            );
        }
        Some(text)
    }
}
