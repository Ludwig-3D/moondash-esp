//! Settings in the flash's NVS partition. They are not encrypted.

use esp_idf_svc::{
    hal::reset,
    nvs::{EspDefaultNvsPartition, EspNvs, NvsDefault},
    sys::EspError,
};
use moondash_esp_app::{
    controller,
    locale::tr_with,
    settings::{MAX_PRINTERS, Rotation, Settings, Shortcut},
};

pub struct Store(EspNvs<NvsDefault>);

impl Store {
    pub fn new(partition: EspDefaultNvsPartition) -> Result<Self, EspError> {
        EspNvs::new(partition, "moondash", true).map(Self)
    }

    pub fn load(&self) -> Result<Settings, EspError> {
        let read = |key: &str| -> Result<String, EspError> {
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
        let mut settings = Settings {
            language: read("language")?,
            brightness: self.0.get_u8("brightness")?.unwrap_or(defaults.brightness),
            sleep_minutes: self.0.get_u8("sleep")?.unwrap_or(defaults.sleep_minutes),
            camera_fps: self.0.get_u8("camera_fps")?.unwrap_or(defaults.camera_fps),
            light: self.0.get_u8("light")?.map_or(defaults.light, |light| light != 0),
            accent: self.0.get_u32("accent")?.unwrap_or(defaults.accent),
            rotation: Rotation::from_degrees(
                i32::from(self.0.get_u8("rotation")?.unwrap_or_default()) * 90,
            ),
            // Before there were several printers; `migrate` hands them on.
            shortcuts: Shortcut::from_text(&read("shortcuts")?),
            ssid: read("ssid")?,
            password: read("password")?,
            host: read("host")?,
            printers: read("printers")?
                .lines()
                .filter(|line| !line.is_empty())
                .map(String::from)
                .collect(),
            printer_names: serde_json::from_str(&read("names")?).unwrap_or_default(),
            ..defaults
        };
        // One key per saved printer, in their order: all in one could exceed what NVS
        // keeps in a string.
        for (index, host) in settings.saved_printers().into_iter().enumerate() {
            let shortcuts = Shortcut::from_text(&read(&shortcuts_key(index))?);
            if !shortcuts.is_empty() {
                settings.printer_shortcuts.insert(host, shortcuts);
            }
        }
        settings.migrate();
        Ok(settings)
    }

    fn write(&self, settings: &Settings) -> Result<(), EspError> {
        self.0.set_str("ssid", &settings.ssid)?;
        self.0.set_str("password", &settings.password)?;
        self.0.set_str("host", &settings.host)?;
        self.0.set_str("printers", &settings.printers.join("\n"))?;
        let names = serde_json::to_string(&settings.printer_names).unwrap_or_default();
        self.0.set_str("names", &names)?;
        self.0.set_str("language", &settings.language)?;
        let printers = settings.saved_printers();
        for index in 0..MAX_PRINTERS {
            let shortcuts = printers
                .get(index)
                .and_then(|host| settings.printer_shortcuts.get(host));
            match shortcuts {
                Some(shortcuts) => self
                    .0
                    .set_str(&shortcuts_key(index), &Shortcut::to_text(shortcuts))?,
                None => {
                    self.0.remove(&shortcuts_key(index))?;
                }
            }
        }
        self.0.remove("shortcuts")?;
        self.0
            .set_u8("rotation", settings.rotation.quarters() as u8)?;
        self.0.set_u8("brightness", settings.brightness)?;
        self.0.set_u8("sleep", settings.sleep_minutes)?;
        self.0.set_u8("camera_fps", settings.camera_fps)?;
        self.0.set_u8("light", settings.light.into())?;
        self.0.set_u32("accent", settings.accent)
    }
}

/// The NVS key of a saved printer's shortcuts; NVS keys have at most 15 characters.
fn shortcuts_key(index: usize) -> String {
    format!("shortcuts{index}")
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
