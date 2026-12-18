//! Firmware updates from the project's GitHub releases: a release tagged `v1.2.3` with
//! the image of each board, named `moondash-esp-<board>.bin`, as the release workflow
//! builds them.

use crate::{
    locale::{tr, tr_with},
    state::{Shared, Wifi},
};
use serde::Deserialize;
use std::{
    io, thread,
    time::{Duration, Instant},
};

const LATEST: &str = "https://api.github.com/repos/Ludwig-3D/moondash-esp/releases/latest";
/// Gives Wi-Fi and the printer time first.
const FIRST_CHECK: Duration = Duration::from_secs(30);
const CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
/// After a failed check.
const RETRY_INTERVAL: Duration = Duration::from_secs(10 * 60);
const POLL: Duration = Duration::from_millis(500);
/// TLS takes some stack.
const STACK_SIZE: usize = if cfg!(target_os = "espidf") {
    16 * 1024
} else {
    1024 * 1024
};

/// What only the device can do.
pub trait Firmware: Send {
    /// The body of an HTTPS request, following redirects.
    fn get(&mut self, url: &str) -> Result<Vec<u8>, String>;
    /// Writes the image into the slot not running and boots it next; `progress` gets
    /// the bytes written so far.
    fn install(&mut self, url: &str, progress: &mut dyn FnMut(u32)) -> Result<(), String>;
    fn restart(&mut self);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    pub url: String,
    pub size: u32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Update {
    /// A newer release than the one running.
    pub available: Option<Release>,
    pub checking: bool,
    /// From 0 to 1 while installing.
    pub progress: Option<f32>,
    /// Why the last check or install failed.
    pub error: Option<String>,
    /// What the user asked for, for the update thread.
    pub wanted: Option<Want>,
    /// Whether it has looked since starting.
    pub checked: bool,
    /// The firmware's version, which releases are compared with.
    pub running: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Want {
    Check,
    Install,
}

#[derive(Deserialize)]
struct Answer {
    tag_name: String,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u32,
}

/// "WT32-SC01 Plus" is "wt32-sc01-plus".
pub fn board_slug(board: &str) -> String {
    board
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>()
        .join("-")
}

fn version(text: &str) -> Option<Vec<u32>> {
    let text = text.trim().trim_start_matches(['v', 'V']);
    let text = text.split(['-', '+']).next()?;
    text.split('.').map(|part| part.parse().ok()).collect()
}

/// The release, if it is newer than `current` and has an image for the board.
fn parse(body: &[u8], current: &str, board: &str) -> Result<Option<Release>, String> {
    let answer: Answer = serde_json::from_slice(body).map_err(|error| error.to_string())?;
    let (Some(latest), Some(running)) = (version(&answer.tag_name), version(current)) else {
        return Err(tr_with("update_bad_version", &answer.tag_name));
    };
    if latest <= running {
        return Ok(None);
    }
    let name = format!("moondash-esp-{}.bin", board_slug(board));
    let asset = answer.assets.into_iter().find(|asset| asset.name == name);
    Ok(asset.map(|asset| Release {
        version: answer.tag_name.trim_start_matches(['v', 'V']).to_owned(),
        url: asset.browser_download_url,
        size: asset.size,
    }))
}

/// Looks for updates now and then, and installs one when asked. `version` is the
/// firmware's, as its release is tagged.
pub fn start(
    shared: Shared,
    firmware: Box<dyn Firmware>,
    board: &str,
    version: &str,
) -> io::Result<()> {
    let board = board.to_owned();
    shared.lock().update.running = version.to_owned();
    thread::Builder::new()
        .name("update".into())
        .stack_size(STACK_SIZE)
        .spawn(move || run(&shared, firmware, &board))?;
    Ok(())
}

fn run(shared: &Shared, mut firmware: Box<dyn Firmware>, board: &str) {
    let current = shared.lock().update.running.clone();
    let mut next = Instant::now() + FIRST_CHECK;
    loop {
        thread::sleep(POLL);
        let (wanted, online, printing) = {
            let mut state = shared.lock();
            let online = matches!(state.wifi, Wifi::Connected { .. });
            let printing = ["printing", "paused"].contains(&state.printer.print_state.as_str());
            (state.update.wanted.take(), online, printing)
        };
        match wanted {
            Some(Want::Install) => {
                let release = shared.lock().update.available.clone();
                let Some(release) = release else { continue };
                if printing {
                    shared.lock().notice = Some(tr("update_printing").into());
                    continue;
                }
                install(shared, firmware.as_mut(), &release);
            }
            Some(Want::Check) => next = Instant::now(),
            None => {}
        }
        if !online || Instant::now() < next {
            continue;
        }
        shared.lock().update.checking = true;
        let found = firmware
            .get(LATEST)
            .and_then(|body| parse(&body, &current, board));
        let mut state = shared.lock();
        let update = &mut state.update;
        update.checking = false;
        update.checked = true;
        match found {
            Ok(release) => {
                next = Instant::now() + CHECK_INTERVAL;
                update.error = None;
                let new = release.is_some() && release != update.available;
                update.available = release;
                if new && let Some(release) = &update.available {
                    log::info!("update: {} is available", release.version);
                    let notice = tr_with("update_available", &release.version);
                    state.notice = Some(notice);
                }
            }
            Err(error) => {
                log::warn!("update check: {error}");
                next = Instant::now() + RETRY_INTERVAL;
                update.error = Some(error);
            }
        }
    }
}

fn install(shared: &Shared, firmware: &mut dyn Firmware, release: &Release) {
    log::info!("update: installing {}", release.version);
    {
        let mut state = shared.lock();
        state.update.progress = Some(0.0);
        state.update.error = None;
    }
    let size = release.size.max(1) as f32;
    let mut progress = |done: u32| {
        shared.lock().update.progress = Some((done as f32 / size).clamp(0.0, 1.0));
    };
    match firmware.install(&release.url, &mut progress) {
        Ok(()) => {
            log::info!("update: installed, restarting");
            shared.lock().update.progress = Some(1.0);
            thread::sleep(Duration::from_secs(1));
            firmware.restart();
        }
        Err(error) => {
            log::error!("update: {error}");
            let mut state = shared.lock();
            state.update.progress = None;
            state.update.error = Some(error.clone());
            state.notice = Some(tr_with("update_failed", error));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANSWER: &str = r#"{"tag_name":"v0.2.0","name":"0.2.0","assets":[
        {"name":"moondash-esp-other.bin","browser_download_url":"https://x/other","size":1},
        {"name":"moondash-esp-wt32-sc01-plus.bin","browser_download_url":"https://x/plus","size":4900000}]}"#;

    #[test]
    fn finds_newer_releases_for_the_board() {
        let release = parse(ANSWER.as_bytes(), "0.1.0", "WT32-SC01 Plus").unwrap();
        assert_eq!(
            release,
            Some(Release {
                version: "0.2.0".into(),
                url: "https://x/plus".into(),
                size: 4_900_000
            })
        );
        assert_eq!(
            parse(ANSWER.as_bytes(), "0.2.0", "WT32-SC01 Plus"),
            Ok(None)
        );
        assert_eq!(
            parse(ANSWER.as_bytes(), "0.10.0", "WT32-SC01 Plus"),
            Ok(None)
        );
        assert_eq!(parse(ANSWER.as_bytes(), "0.1.0", "Another Board"), Ok(None));
        assert!(parse(b"{}", "0.1.0", "WT32-SC01 Plus").is_err());
        assert_eq!(board_slug("WT32-SC01 Plus"), "wt32-sc01-plus");
        assert!(version("v1.2.3-beta") > version("1.2.2"));
    }
}
