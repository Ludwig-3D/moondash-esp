use crate::locale::tr;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

// Wi-Fi limits: 32 bytes for a network name, 64 for a WPA2 password.
pub const MAX_SSID: usize = 32;
pub const MAX_PASSWORD: usize = 64;

/// The backlight can't be turned off by accident.
pub const MIN_BRIGHTNESS: u8 = 10;
/// More don't fit on the action bar.
pub const MAX_SHORTCUTS: usize = 1;

/// The icons to choose from, named as in Moondash's configuration.
pub const SHORTCUT_ICONS: [&str; 6] = [
    "mdi-lightbulb",
    "mdi-fan",
    "mdi-printer-3d",
    "mdi-printer-3d-nozzle-heat",
    "mdi-printer-3d-nozzle",
    "mdi-led-strip-variant",
];

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Shortcut {
    pub name: String,
    pub icon: String,
    /// Commands for when the sensor is off and on. An empty one stands for the other.
    pub inactive: String,
    pub active: String,
    /// Such as "output_pin light" or "led case white".
    pub sensor: String,
}

impl Shortcut {
    pub fn to_text(shortcuts: &[Self]) -> String {
        serde_json::to_string(shortcuts).unwrap_or_default()
    }

    pub fn from_text(text: &str) -> Vec<Self> {
        let mut shortcuts: Vec<Self> = serde_json::from_str(text).unwrap_or_default();
        shortcuts.truncate(MAX_SHORTCUTS);
        shortcuts
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.name.is_empty() || self.name.contains(['[', ']', '\n', '\r']) {
            return Err(tr("enter_a_unique_shortcut_name").into());
        }
        let bad = |text: &String| text.starts_with('_') || text.contains(['\n', '\r']);
        if self.inactive.is_empty() || bad(&self.inactive) || bad(&self.active) {
            return Err(tr("enter_a_single_line_g_code_command").into());
        }
        Ok(())
    }

    /// What to run while the sensor is on or off.
    pub fn script(&self, is_active: bool) -> &str {
        if is_active && !self.active.is_empty() {
            &self.active
        } else {
            &self.inactive
        }
    }

    /// Whether the sensor's value counts as on.
    pub fn is_active(&self, value: Option<f32>) -> bool {
        let pin = self.sensor.starts_with("output_pin ") || self.sensor.starts_with("led ");
        value.is_some_and(|value| value >= if pin { 0.5 } else { 0.2 })
    }
}

/// How far the display is turned clockwise from landscape.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "i32", into = "i32")]
pub struct Rotation(u8);

impl From<i32> for Rotation {
    fn from(degrees: i32) -> Self {
        Self::from_degrees(degrees)
    }
}

impl From<Rotation> for i32 {
    fn from(rotation: Rotation) -> Self {
        rotation.degrees()
    }
}

impl Rotation {
    pub fn from_degrees(degrees: i32) -> Self {
        Self((degrees.rem_euclid(360) / 90) as u8)
    }

    pub fn degrees(self) -> i32 {
        i32::from(self.0) * 90
    }

    /// Quarter turns, from 0 to 3.
    pub fn quarters(self) -> usize {
        self.0.into()
    }

    /// The screen's width and height, from the panel's short and long side.
    pub fn size(self, (short, long): (u32, u32)) -> (u32, u32) {
        if self.0.is_multiple_of(2) {
            (long, short)
        } else {
            (short, long)
        }
    }

    /// Where a point of the upright panel is on the screen.
    pub fn place(self, (x, y): (u32, u32), (short, long): (u32, u32)) -> (u32, u32) {
        let (right, bottom) = (short - 1, long - 1);
        let (x, y) = (x.min(right), y.min(bottom));
        match self.0 {
            0 => (y, right - x),
            1 => (x, y),
            2 => (bottom - y, x),
            _ => (right - x, bottom - y),
        }
    }
}

pub const MAX_PRINTERS: usize = 6;

/// The accent colors to choose from; the first is Moondash's blue.
pub const ACCENTS: [u32; 8] = [
    0x2196f3, 0x009688, 0x4caf50, 0xffc107, 0xff9800, 0xf44336, 0xe91e63, 0x9c27b0,
];

/// The camera pictures per second the device's chip can manage: which one it starts
/// with, and how many can be chosen at most.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CameraRates {
    pub default: u8,
    pub max: u8,
}

impl CameraRates {
    /// What's chosen, or the default if nothing is, within what the chip manages.
    pub fn chosen(self, fps: u8) -> u8 {
        let max = self.max.max(1);
        if fps == 0 { self.default } else { fps }.clamp(1, max)
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Empty until the user has chosen one.
    pub language: String,
    pub ssid: String,
    pub password: String,
    /// The printer in use.
    pub host: String,
    /// All saved printers, the one in use included; at most `MAX_PRINTERS`.
    pub printers: Vec<String>,
    /// What the saved printers call themselves, by address, once they told.
    pub printer_names: BTreeMap<String, String>,
    /// In percent.
    pub brightness: u8,
    /// Minutes without a touch until the screen turns off; 0 keeps it on.
    pub sleep_minutes: u8,
    /// Camera pictures per second; 0 for the chip's default.
    pub camera_fps: u8,
    pub rotation: Rotation,
    /// Light colors instead of dark ones.
    pub light: bool,
    /// One of `ACCENTS`, as 0xRRGGBB.
    pub accent: u32,
    /// Macros on the dashboard's action bar, by printer address.
    pub printer_shortcuts: BTreeMap<String, Vec<Shortcut>>,
    /// The macros from before they were kept per printer; `migrate` gives them to the
    /// printer in use.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub shortcuts: Vec<Shortcut>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: String::new(),
            ssid: String::new(),
            password: String::new(),
            host: String::new(),
            printers: Vec::new(),
            printer_names: BTreeMap::new(),
            brightness: 80,
            sleep_minutes: 0,
            camera_fps: 0,
            rotation: Rotation::default(),
            light: false,
            accent: ACCENTS[0],
            printer_shortcuts: BTreeMap::new(),
            shortcuts: Vec::new(),
        }
    }
}

impl Settings {
    /// Gives the shortcuts from before there were several printers to the one in use.
    pub fn migrate(&mut self) {
        if !self.shortcuts.is_empty() && !self.host.is_empty() {
            let shortcuts = std::mem::take(&mut self.shortcuts);
            self.printer_shortcuts
                .entry(self.host.clone())
                .or_insert(shortcuts);
        }
    }

    /// The shortcuts of the printer in use.
    pub fn active_shortcuts(&self) -> Vec<Shortcut> {
        self.printer_shortcuts
            .get(&self.host)
            .cloned()
            .unwrap_or_default()
    }

    /// The saved printers; settings from before there were several only have `host`.
    pub fn saved_printers(&self) -> Vec<String> {
        let mut printers = self.printers.clone();
        if !self.host.is_empty() && !printers.contains(&self.host) {
            printers.insert(0, self.host.clone());
        }
        printers.truncate(MAX_PRINTERS);
        printers
    }

    pub fn is_complete(&self) -> bool {
        self.validate_wifi().is_ok() && Endpoint::parse(&self.host).is_ok()
    }

    pub fn validate_wifi(&self) -> Result<(), String> {
        if self.ssid.is_empty() {
            return Err(tr("e_ssid_empty").into());
        }
        if self.ssid.len() > MAX_SSID {
            return Err(tr("e_ssid_long").into());
        }
        if !self.password.is_empty() && !(8..=MAX_PASSWORD).contains(&self.password.len()) {
            return Err(tr("e_password").into());
        }
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Endpoint {
    pub host: String,
    pub port: u16,
    pub path: String,
}

impl Endpoint {
    /// A bare address uses Moonraker's own port; a URL uses the one it names, or 80.
    pub fn parse(input: &str) -> Result<Self, String> {
        let input = input.trim();
        let (rest, default_port) = match input.split_once("://") {
            Some(("http" | "ws", rest)) => (rest, 80),
            Some(("https" | "wss", _)) => {
                return Err(tr("e_https").into());
            }
            Some(_) => return Err(tr("e_scheme").into()),
            None => (input, 7125),
        };
        let (authority, path) = match rest.split_once('/') {
            Some((authority, path)) => (authority, path.trim_matches('/')),
            None => (rest, ""),
        };
        let (host, port) = match authority.rsplit_once(':') {
            Some((host, port)) => (
                host,
                port.parse()
                    .ok()
                    .filter(|port| *port != 0)
                    .ok_or(tr("e_port"))?,
            ),
            None => (authority, default_port),
        };
        if host.is_empty() {
            return Err(tr("e_host_empty").into());
        }
        if !host
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
            || !path.bytes().all(|byte| byte.is_ascii_graphic())
        {
            return Err(tr("e_host").into());
        }
        let path = match path {
            "" => "/websocket".to_owned(),
            path if path == "websocket" || path.ends_with("/websocket") => format!("/{path}"),
            path => format!("/{path}/websocket"),
        };
        Ok(Self {
            host: host.to_owned(),
            port,
            path,
        })
    }

    /// The path in front of Moonraker's own, for a server behind a proxy.
    pub fn base_path(&self) -> &str {
        self.path.strip_suffix("/websocket").unwrap_or_default()
    }

    pub fn url(&self) -> String {
        format!("ws://{}:{}{}", self.host, self.port, self.path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(input: &str) -> Result<String, String> {
        Endpoint::parse(input).map(|endpoint| endpoint.url())
    }

    #[test]
    fn addresses() {
        assert_eq!(url(" 10.0.0.5 ").unwrap(), "ws://10.0.0.5:7125/websocket");
        assert_eq!(url("voron.lan:80").unwrap(), "ws://voron.lan:80/websocket");
        assert_eq!(
            url("http://voron.lan/").unwrap(),
            "ws://voron.lan:80/websocket"
        );
        assert_eq!(
            url("ws://voron.lan:7125/websocket").unwrap(),
            "ws://voron.lan:7125/websocket"
        );
        assert_eq!(
            url("voron.lan/one").unwrap(),
            "ws://voron.lan:7125/one/websocket"
        );
        for bad in [
            "",
            "http://",
            "https://voron.lan",
            "ftp://a",
            "a:0",
            "a:99999",
            "a b",
            "a\r\nb",
        ] {
            assert!(url(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn rotation() {
        let panel = (320, 480);
        let corner = |degrees| Rotation::from_degrees(degrees).place((0, 0), panel);
        assert_eq!(
            [0, 90, 180, 270].map(corner),
            [(0, 319), (0, 0), (479, 0), (319, 479)]
        );
        for degrees in [0, 90, 180, 270] {
            let rotation = Rotation::from_degrees(degrees);
            assert_eq!(rotation.degrees(), degrees);
            let (width, height) = rotation.size(panel);
            let (x, y) = rotation.place((999, 999), panel);
            assert!(x < width && y < height);
        }
        let text = serde_json::to_string(&Rotation::from_degrees(270)).unwrap();
        assert_eq!(text, "270");
        assert_eq!(
            serde_json::from_str::<Rotation>("90").unwrap().size(panel),
            (320, 480)
        );
    }

    #[test]
    fn shortcuts() {
        let light = Shortcut {
            name: "Light".into(),
            icon: SHORTCUT_ICONS[0].into(),
            inactive: "LIGHT_ON".into(),
            active: "LIGHT_OFF".into(),
            sensor: "output_pin light".into(),
        };
        let all = [light.clone()];
        assert_eq!(Shortcut::from_text(&Shortcut::to_text(&all)), all);
        // Saved by an earlier version.
        assert!(Shortcut::from_text("LIGHT:1,CLEAN:0").is_empty());
        assert_eq!(light.script(light.is_active(Some(1.0))), "LIGHT_OFF");
        assert_eq!(light.script(light.is_active(Some(0.3))), "LIGHT_ON");
        assert!(!light.is_active(None) && light.validate().is_ok());
        let hidden = Shortcut {
            inactive: "_X".into(),
            ..light
        };
        assert!(hidden.validate().is_err());
    }

    #[test]
    fn validation() {
        let mut settings = Settings {
            ssid: "Workshop".into(),
            password: String::new(),
            host: "10.0.0.5".into(),
            ..Default::default()
        };
        assert!(settings.is_complete());
        settings.password = "short".into();
        assert!(!settings.is_complete());
        settings.password = "long enough".into();
        assert!(settings.is_complete());
        settings.ssid.clear();
        assert!(!settings.is_complete());
    }

    #[test]
    fn old_shortcuts_go_to_the_printer_in_use() {
        let light = Shortcut {
            name: "Light".into(),
            ..Default::default()
        };
        let mut settings = Settings {
            host: "voron.local".into(),
            shortcuts: vec![light.clone()],
            ..Default::default()
        };
        settings.migrate();
        assert!(settings.shortcuts.is_empty());
        assert_eq!(settings.active_shortcuts(), std::slice::from_ref(&light));
        settings.host = "ender.lan".into();
        assert!(settings.active_shortcuts().is_empty());
        settings.migrate();
        assert_eq!(settings.printer_shortcuts.len(), 1);
    }

    #[test]
    fn saved_printers_include_the_one_in_use() {
        let mut settings = Settings {
            host: "voron.local".into(),
            ..Default::default()
        };
        assert_eq!(settings.saved_printers(), ["voron.local"]);
        settings.printers = vec!["ender.lan".into(), "voron.local".into()];
        assert_eq!(settings.saved_printers(), ["ender.lan", "voron.local"]);
        settings.host.clear();
        assert_eq!(settings.saved_printers(), ["ender.lan", "voron.local"]);
    }
}
