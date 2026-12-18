//! The interface in a desktop window, against a real Moonraker.
//! Usage: moondash-esp-simulator [moonraker-address]
//! Without an address or saved settings it starts with the setup.

use moondash_esp_app::{
    Dash, MainWindow,
    controller::{self, Store, WifiDriver},
    settings::{Rotation, Settings},
    state::{Network, Shared},
    view,
};
use slint::{ComponentHandle, LogicalSize, Timer, TimerMode};
use std::{
    error::Error,
    fs,
    net::{Ipv4Addr, SocketAddr, UdpSocket},
    thread,
    time::Duration,
};

const SETTINGS: &str = "simulator-settings.json";
/// The short and long side of the simulated panel.
const PANEL: (u32, u32) = (320, 480);

struct StderrLog;

impl log::Log for StderrLog {
    fn enabled(&self, _: &log::Metadata) -> bool {
        true
    }
    fn log(&self, record: &log::Record) {
        if record.target().starts_with("moondash") {
            eprintln!("{} {}", record.level(), record.args());
        }
    }
    fn flush(&self) {}
}

/// Pretends to join networks; the computer's own connection does the work.
/// The password "wrong password" is refused.
#[derive(Default)]
struct FakeWifi {
    joined: bool,
}

impl WifiDriver for FakeWifi {
    fn scan(&mut self) -> Result<Vec<Network>, String> {
        thread::sleep(Duration::from_secs(2));
        Ok([
            ("Workshop", -48, true),
            ("Guests", -63, false),
            ("Neighbour", -71, true),
            ("Far away", -85, true),
        ]
        .map(|(ssid, signal, secured)| Network {
            ssid: ssid.into(),
            signal,
            secured,
        })
        .into())
    }

    fn join(&mut self, _: &str, password: &str) -> Result<(), String> {
        thread::sleep(Duration::from_secs(1));
        self.joined = password != "wrong password";
        self.joined
            .then_some(())
            .ok_or_else(|| "Wrong password".into())
    }

    fn address(&mut self) -> Option<Ipv4Addr> {
        if !self.joined {
            return None;
        }
        // Nothing is sent; this only picks the address the computer would use.
        let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
        socket.connect("192.0.2.1:9").ok()?;
        match socket.local_addr().ok()? {
            SocketAddr::V4(address) => Some(*address.ip()),
            SocketAddr::V6(_) => None,
        }
    }
}

struct SettingsFile;

impl Store for SettingsFile {
    fn save(&mut self, settings: &Settings) -> Result<(), String> {
        let text = serde_json::to_string_pretty(settings).map_err(|error| error.to_string())?;
        fs::write(SETTINGS, text).map_err(|error| error.to_string())
    }

    fn restart(&mut self) {
        log::info!("the device would restart now");
        std::process::exit(0);
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    log::set_logger(&StderrLog)?;
    log::set_max_level(log::LevelFilter::Info);

    let mut settings: Settings = fs::read_to_string(SETTINGS)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    if let Some(host) = std::env::args().nth(1) {
        settings.host = host;
        if settings.ssid.is_empty() {
            settings.ssid = "Workshop".into();
        }
    }

    let shared = Shared::default();
    let commands = controller::start(
        settings.clone(),
        shared.clone(),
        Box::new(FakeWifi::default()),
        Box::new(SettingsFile),
    )?;
    let window = MainWindow::new()?;
    let _timer = view::attach(
        &window,
        &settings,
        moondash_esp_app::settings::CameraRates { default: 1, max: 2 },
        shared,
        commands,
    );
    let turning = Timer::default();
    let weak = window.as_weak();
    let mut shown = None;
    turning.start(TimerMode::Repeated, Duration::from_millis(50), move || {
        let Some(window) = weak.upgrade() else { return };
        let rotation = Rotation::from_degrees(window.global::<Dash>().get_rotation());
        if shown != Some(rotation) {
            shown = Some(rotation);
            let (width, height) = rotation.size(PANEL);
            let size = LogicalSize::new(width as f32, height as f32);
            window.window().set_size(size);
        }
    });
    window.run()?;
    Ok(())
}
