use crate::locale::tr;
use serde::{Deserialize, Serialize};

// Wi-Fi limits: 32 bytes for a network name, 64 for a WPA2 password.
pub const MAX_SSID: usize = 32;
pub const MAX_PASSWORD: usize = 64;

/// The backlight can't be turned off by accident.
pub const MIN_BRIGHTNESS: u8 = 10;
/// More don't fit on the action bar.
pub const MAX_SHORTCUTS: usize = 2;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Empty until the user has chosen one.
    pub language: String,
    pub ssid: String,
    pub password: String,
    pub host: String,
    /// In percent.
    pub brightness: u8,
    /// Minutes without a touch until the screen turns off; 0 keeps it on.
    pub sleep_minutes: u8,
    /// Macros on the dashboard's action bar.
    pub shortcuts: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: String::new(),
            ssid: String::new(),
            password: String::new(),
            host: String::new(),
            brightness: 80,
            sleep_minutes: 0,
            shortcuts: Vec::new(),
        }
    }
}

impl Settings {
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
}
