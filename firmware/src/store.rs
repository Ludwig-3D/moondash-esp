//! Settings in the flash's NVS partition. They are not encrypted.

use esp_idf_svc::{
    hal::reset,
    nvs::{EspDefaultNvsPartition, EspNvs, NvsDefault},
    sys::EspError,
};
use moondash_esp_app::{
    controller,
    locale::tr_with,
    settings::{Rotation, Settings, Shortcut},
};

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
            camera_fps: self.0.get_u8("camera_fps")?.unwrap_or(defaults.camera_fps),
            light: self.0.get_u8("light")?.map_or(defaults.light, |light| light != 0),
            accent: self.0.get_u32("accent")?.unwrap_or(defaults.accent),
            rotation: Rotation::from_degrees(
                i32::from(self.0.get_u8("rotation")?.unwrap_or_default()) * 90,
            ),
            shortcuts: Shortcut::from_text(&read("shortcuts")?),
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
        self.0
            .set_str("shortcuts", &Shortcut::to_text(&settings.shortcuts))?;
        self.0
            .set_u8("rotation", settings.rotation.quarters() as u8)?;
        self.0.set_u8("brightness", settings.brightness)?;
        self.0.set_u8("sleep", settings.sleep_minutes)?;
        self.0.set_u8("camera_fps", settings.camera_fps)?;
        self.0.set_u8("light", settings.light.into())?;
        self.0.set_u32("accent", settings.accent)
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
