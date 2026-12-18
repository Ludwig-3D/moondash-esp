//! Firmware updates: HTTPS downloads written into the app slot that is not running.

use esp_idf_svc::{
    hal::reset,
    http::{
        Method,
        client::{Configuration, EspHttpConnection},
    },
    sys::{self, EspError, esp},
};
use moondash_esp_app::update::Firmware;
use std::{ffi::c_void, ptr, time::Duration};

const TIMEOUT: Duration = Duration::from_secs(30);
/// A release's description is a few kilobytes.
const MAX_ANSWER: usize = 256 * 1024;
const CHUNK: usize = 4096;

pub struct Ota;

/// The app partition running, such as "ota_0".
pub fn running_slot() -> String {
    // SAFETY: the partition table lives as long as the program, and its label is a
    // terminated string.
    unsafe {
        let partition = sys::esp_ota_get_running_partition();
        if partition.is_null() {
            return "?".into();
        }
        let label = (*partition).label.as_ptr();
        std::ffi::CStr::from_ptr(label)
            .to_string_lossy()
            .into_owned()
    }
}

fn text(error: EspError) -> String {
    error.to_string()
}

/// A GET whose answer is ready to read.
fn open(url: &str, accept: &str) -> Result<EspHttpConnection, String> {
    let mut connection = EspHttpConnection::new(&Configuration {
        // GitHub's headers and the signed download address it redirects to are long.
        buffer_size: Some(8 * 1024),
        buffer_size_tx: Some(4 * 1024),
        timeout: Some(TIMEOUT),
        crt_bundle_attach: Some(sys::esp_crt_bundle_attach),
        ..Default::default()
    })
    .map_err(text)?;
    let headers = [("User-Agent", "moondash-esp"), ("Accept", accept)];
    connection
        .initiate_request(Method::Get, url, &headers)
        .map_err(text)?;
    connection.initiate_response().map_err(text)?;
    match connection.status() {
        200 => Ok(connection),
        status => Err(format!("HTTP {status}")),
    }
}

impl Firmware for Ota {
    fn get(&mut self, url: &str) -> Result<Vec<u8>, String> {
        let mut connection = open(url, "application/vnd.github+json")?;
        let mut body = Vec::new();
        let mut chunk = [0; 1024];
        loop {
            let read = connection.read(&mut chunk).map_err(text)?;
            if read == 0 {
                return Ok(body);
            }
            body.extend_from_slice(&chunk[..read]);
            if body.len() > MAX_ANSWER {
                return Err("too large".into());
            }
        }
    }

    fn install(&mut self, url: &str, progress: &mut dyn FnMut(u32)) -> Result<(), String> {
        let mut connection = open(url, "application/octet-stream")?;
        // SAFETY: the partition comes from the partition table and lives as long as the
        // program; the handle is only used here, and aborted on every error.
        unsafe {
            let partition = sys::esp_ota_get_next_update_partition(ptr::null());
            if partition.is_null() {
                return Err("no update partition".into());
            }
            let mut handle: sys::esp_ota_handle_t = 0;
            // Erases while writing: erasing the whole slot first would stop the display
            // for many seconds.
            esp!(sys::esp_ota_begin(
                partition,
                sys::OTA_WITH_SEQUENTIAL_WRITES as usize,
                &mut handle
            ))
            .map_err(text)?;
            let mut chunk = vec![0; CHUNK];
            let mut written = 0;
            let copied = loop {
                let read = match connection.read(&mut chunk) {
                    Ok(0) => break Ok(()),
                    Ok(read) => read,
                    Err(error) => break Err(text(error)),
                };
                let result = esp!(sys::esp_ota_write(
                    handle,
                    chunk.as_ptr().cast::<c_void>(),
                    read
                ));
                if let Err(error) = result {
                    break Err(text(error));
                }
                written += read as u32;
                progress(written);
            };
            if let Err(error) = copied {
                sys::esp_ota_abort(handle);
                return Err(error);
            }
            // Checks the image before it may boot.
            esp!(sys::esp_ota_end(handle)).map_err(text)?;
            esp!(sys::esp_ota_set_boot_partition(partition)).map_err(text)
        }
    }

    fn restart(&mut self) {
        reset::restart();
    }
}
