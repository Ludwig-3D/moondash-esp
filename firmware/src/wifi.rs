//! The board's Wi-Fi radio.

use esp_idf_svc::{
    eventloop::{EspSubscription, EspSystemEventLoop, System},
    hal::modem::Modem,
    ipv4::{
        ClientConfiguration as IpClientConfiguration, Configuration as IpConfiguration,
        DHCPClientSettings,
    },
    netif::{EspNetif, NetifConfiguration},
    nvs::EspDefaultNvsPartition,
    sys::{self, EspError},
    wifi::{
        AuthMethod, ClientConfiguration, Configuration, EspWifi, WifiDeviceId,
        WifiDriver as EspWifiDriver, WifiEvent,
    },
};
use moondash_esp_app::{
    controller::WifiDriver,
    locale::{tr, tr_with},
    state::Network,
};
use std::{
    net::Ipv4Addr,
    sync::{
        Arc,
        atomic::{AtomicU16, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

const JOIN_TIMEOUT: Duration = Duration::from_secs(20);
/// Access points sometimes turn down the first try.
const ATTEMPTS: u32 = 3;

fn hostname(mac: [u8; 6]) -> String {
    format!(
        "moondash-esp-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
        mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
    )
}

pub struct Wifi {
    driver: EspWifi<'static>,
    /// Why the last connection ended; 0 while there is nothing to report.
    reason: Arc<AtomicU16>,
    _events: EspSubscription<'static, System>,
}

impl Wifi {
    pub fn new(modem: Modem<'static>, partition: EspDefaultNvsPartition) -> Result<Self, EspError> {
        let events = EspSystemEventLoop::take()?;
        let reason = Arc::new(AtomicU16::new(0));
        let subscription = events.subscribe::<WifiEvent, _>({
            let reason = reason.clone();
            move |event| {
                if let WifiEvent::StaDisconnected(details) = event {
                    reason.store(details.reason(), Ordering::Relaxed);
                }
            }
        })?;
        let wifi = EspWifiDriver::new(modem, events, Some(partition))?;
        let hostname = hostname(wifi.get_mac(WifiDeviceId::Sta)?);
        let sta_netif = EspNetif::new_with_conf(&NetifConfiguration {
            ip_configuration: Some(IpConfiguration::Client(IpClientConfiguration::DHCP(
                DHCPClientSettings {
                    hostname: Some(hostname.as_str().try_into().unwrap()),
                },
            ))),
            ..NetifConfiguration::wifi_default_client()
        })?;
        let mut driver = EspWifi::wrap_all(
            wifi,
            sta_netif,
            #[cfg(esp_idf_esp_wifi_softap_support)]
            EspNetif::new(esp_idf_svc::netif::NetifStack::Ap)?,
        )?;
        driver.set_configuration(&Configuration::Client(ClientConfiguration::default()))?;
        driver.start()?;
        // Saving power turns the radio off and on all the time. The driver needs memory for
        // that each time and aborts without it, and the display isn't on a battery.
        // SAFETY: the driver has been started.
        sys::esp!(unsafe { sys::esp_wifi_set_ps(sys::wifi_ps_type_t_WIFI_PS_NONE) })?;
        Ok(Self {
            driver,
            reason,
            _events: subscription,
        })
    }

    fn connect(&mut self) -> Result<(), String> {
        let deadline = Instant::now() + JOIN_TIMEOUT;
        let mut reason = 0;
        for _ in 0..ATTEMPTS {
            self.reason.store(0, Ordering::Relaxed);
            self.driver.connect().map_err(|error| error.to_string())?;
            loop {
                if self.address().is_some() {
                    return Ok(());
                }
                reason = self.reason.load(Ordering::Relaxed);
                if reason != 0 {
                    break;
                }
                if Instant::now() >= deadline {
                    return Err(tr("e_wifi_time").into());
                }
                thread::sleep(Duration::from_millis(100));
            }
        }
        Err(explain(reason))
    }
}

impl WifiDriver for Wifi {
    fn scan(&mut self) -> Result<Vec<Network>, String> {
        let found = self.driver.scan().map_err(|error| error.to_string())?;
        Ok(found
            .into_iter()
            .map(|network| Network {
                ssid: network.ssid.as_str().to_owned(),
                signal: network.signal_strength,
                secured: network.auth_method != Some(AuthMethod::None),
            })
            .collect())
    }

    fn join(&mut self, ssid: &str, password: &str) -> Result<(), String> {
        let configuration = Configuration::Client(ClientConfiguration {
            ssid: ssid.try_into().map_err(|_| tr("e_ssid_long"))?,
            password: password.try_into().map_err(|_| tr("e_password_long"))?,
            auth_method: if password.is_empty() {
                AuthMethod::None
            } else {
                AuthMethod::WPA2Personal
            },
            ..Default::default()
        });
        self.leave();
        self.driver
            .set_configuration(&configuration)
            .map_err(|error| error.to_string())?;
        let result = self.connect();
        if result.is_err() {
            // A connection attempt still running would block the next scan.
            self.leave();
        }
        result
    }

    fn address(&mut self) -> Option<Ipv4Addr> {
        if !self.driver.is_up().unwrap_or(false) {
            return None;
        }
        self.driver
            .sta_netif()
            .get_ip_info()
            .ok()
            .map(|info| info.ip)
    }
}

impl Wifi {
    /// Waits for the disconnect, so its event isn't taken for the next join's failure.
    fn leave(&mut self) {
        let connected = self.driver.is_connected().unwrap_or(false);
        self.reason.store(0, Ordering::Relaxed);
        let _ = self.driver.disconnect();
        let deadline = Instant::now() + Duration::from_secs(2);
        while connected && self.reason.load(Ordering::Relaxed) == 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
    }
}

fn explain(reason: u16) -> String {
    match u32::from(reason) {
        sys::wifi_err_reason_t_WIFI_REASON_AUTH_EXPIRE
        | sys::wifi_err_reason_t_WIFI_REASON_MIC_FAILURE
        | sys::wifi_err_reason_t_WIFI_REASON_4WAY_HANDSHAKE_TIMEOUT
        | sys::wifi_err_reason_t_WIFI_REASON_AUTH_FAIL
        | sys::wifi_err_reason_t_WIFI_REASON_HANDSHAKE_TIMEOUT => tr("e_wifi_password").into(),
        sys::wifi_err_reason_t_WIFI_REASON_NO_AP_FOUND => tr("e_wifi_missing").into(),
        sys::wifi_err_reason_t_WIFI_REASON_NO_AP_FOUND_W_COMPATIBLE_SECURITY
        | sys::wifi_err_reason_t_WIFI_REASON_NO_AP_FOUND_IN_AUTHMODE_THRESHOLD => {
            tr("e_wifi_security").into()
        }
        _ => tr_with("e_wifi_reason", reason),
    }
}

#[cfg(test)]
mod tests {
    use super::hostname;

    #[test]
    fn hostname_uses_all_mac_bytes_with_leading_zeroes() {
        assert_eq!(
            hostname([0x00, 0x01, 0x0A, 0x10, 0xAB, 0xFF]),
            "moondash-esp-00010A10ABFF"
        );
    }
}
