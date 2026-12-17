//! Settings in the flash's NVS partition. They are not encrypted.

use esp_idf_svc::{
    hal::reset,
    nvs::{EspDefaultNvsPartition, EspNvs, NvsDefault},
    sys::EspError,
};
use moondash_sc01_app::{controller, locale::tr_with, settings::Settings};

pub struct Store(EspNvs<NvsDefault>);

impl Store {
    pub fn new(partition: EspDefaultNvsPartition) -> Result<Self, EspError> {
        EspNvs::new(partition, "moondash", true).map(Self)
    }

    pub fn load(&self) -> Result<Settings, EspError> {
        let read = |key| -> Result<String, EspError> {
            let Some(length) = self.0.str_len(key)? else {
                return Ok(String::new());
            };
            let mut buffer = vec![0; length];
            Ok(self
                .0
                .get_str(key, &mut buffer)?
                .unwrap_or_default()
                .to_owned())
        };
        let defaults = Settings::default();
        Ok(Settings {
            language: read("language")?,
            brightness: self.0.get_u8("brightness")?.unwrap_or(defaults.brightness),
            sleep_minutes: self.0.get_u8("sleep")?.unwrap_or(defaults.sleep_minutes),
            shortcuts: read("shortcuts")?
                .split(',')
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
                .collect(),
            ssid: read("ssid")?,
            password: read("password")?,
            host: read("host")?,
        })
    }

    fn write(&self, settings: &Settings) -> Result<(), EspError> {
        self.0.set_str("ssid", &settings.ssid)?;
        self.0.set_str("password", &settings.password)?;
        self.0.set_str("host", &settings.host)?;
        self.0.set_str("language", &settings.language)?;
        self.0.set_str("shortcuts", &settings.shortcuts.join(","))?;
        self.0.set_u8("brightness", settings.brightness)?;
        self.0.set_u8("sleep", settings.sleep_minutes)
    }
}

impl controller::Store for Store {
    fn save(&mut self, settings: &Settings) -> Result<(), String> {
        self.write(settings)
            .map_err(|error| tr_with("e_save", error))
    }

    fn restart(&mut self) {
        reset::restart();
    }
}
