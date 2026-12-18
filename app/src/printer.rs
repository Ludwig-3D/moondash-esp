//! The printer's status: which Klipper objects to follow and how updates merge.

use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Map, Value, json, value::RawValue};
use std::collections::{BTreeMap, HashMap};

const LED_CHANNELS: [&str; 4] = ["red", "green", "blue", "white"];
/// AFC names its lanes after the stepper, or just "lane" for units without one.
const LANE_PREFIXES: [&str; 2] = ["AFC_stepper ", "AFC_lane "];

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Heater {
    pub temperature: Option<f32>,
    pub target: f32,
}

/// How far from the target a heater counts as heating or cooling, in °C.
const TREND_MARGIN: f32 = 3.0;
/// A heater that is off only counts as cooling while it's warmer than this, in °C.
const WARM: f32 = 40.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trend {
    Heating,
    Cooling,
    /// At its target, or off and cold.
    Steady,
}

impl Heater {
    pub fn trend(&self) -> Trend {
        let Some(temperature) = self.temperature else {
            return Trend::Steady;
        };
        if self.target > 0.0 && temperature < self.target - TREND_MARGIN {
            Trend::Heating
        } else if temperature > self.target + TREND_MARGIN
            && (self.target > 0.0 || temperature > WARM)
        {
            Trend::Cooling
        } else {
            Trend::Steady
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    X,
    Y,
    Z,
}

impl Axis {
    pub fn letter(self) -> char {
        match self {
            Self::X => 'X',
            Self::Y => 'Y',
            Self::Z => 'Z',
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JogDirection {
    Negative,
    Positive,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JogStep {
    Tenth,
    One,
    Five,
    Ten,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Leveling {
    QuadGantry,
    ZTilt,
    BedMesh,
    BedTilt,
    ScrewsTilt,
    BedScrews,
    Delta,
}

impl Leveling {
    pub fn command(self) -> &'static str {
        match self {
            Self::QuadGantry => "QUAD_GANTRY_LEVEL",
            Self::ZTilt => "Z_TILT_ADJUST",
            Self::BedMesh => "BED_MESH_CALIBRATE",
            Self::BedTilt => "BED_TILT_CALIBRATE",
            Self::ScrewsTilt => "SCREWS_TILT_CALCULATE",
            Self::BedScrews => "BED_SCREWS_ADJUST",
            Self::Delta => "DELTA_CALIBRATE",
        }
    }

    /// Its name, short enough to go under its icon.
    pub fn short_text(self) -> &'static str {
        match self {
            Self::QuadGantry => "motion_qgl_short",
            Self::ZTilt => "motion_z_tilt_short",
            Self::BedMesh => "motion_bed_mesh_short",
            Self::BedTilt => "motion_bed_tilt_short",
            Self::ScrewsTilt => "motion_screws_tilt_short",
            Self::BedScrews => "motion_bed_screws_short",
            Self::Delta => "motion_delta_short",
        }
    }

    pub fn text(self) -> &'static str {
        match self {
            Self::QuadGantry => "motion_qgl",
            Self::ZTilt => "motion_z_tilt",
            Self::BedMesh => "motion_bed_mesh",
            Self::BedTilt => "motion_bed_tilt",
            Self::ScrewsTilt => "motion_screws_tilt",
            Self::BedScrews => "motion_bed_screws",
            Self::Delta => "motion_delta",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Printer {
    /// Klipper's state: ready, startup, shutdown, error or disconnected.
    pub klippy: String,
    pub message: String,
    pub print_state: String,
    pub filename: String,
    pub print_duration: f32,
    pub progress: f32,
    pub layer: Option<u32>,
    pub layers: Option<u32>,
    pub nozzle: Heater,
    pub bed: Heater,
    /// The object that measures the chamber, if there is one.
    pub chamber_object: Option<String>,
    pub chamber: Heater,
    /// These are 1 at 100%.
    pub fan: f32,
    /// Speed of all fans by object name, including the part cooling fan.
    pub fans: BTreeMap<String, f32>,
    pub speed: f32,
    pub flow: f32,
    pub pressure_advance: Option<f32>,
    /// The highest one, in mm/s².
    pub acceleration: Option<f32>,
    /// Klipper's axes that have been homed, such as "xyz".
    pub homed_axes: String,
    /// Configured Klipper bed-leveling routines.
    pub levelings: Vec<Leveling>,
    pub afc: Option<Afc>,
    /// Names of the macros meant for users.
    pub macros: Vec<String>,
    /// What can tell whether a shortcut is on, such as "output_pin light".
    pub sensors: Vec<String>,
    /// Values of those that aren't fans.
    pub pins: BTreeMap<String, f32>,
}

impl Default for Printer {
    fn default() -> Self {
        Self {
            klippy: String::new(),
            message: String::new(),
            print_state: String::new(),
            filename: String::new(),
            print_duration: 0.0,
            progress: 0.0,
            layer: None,
            layers: None,
            nozzle: Heater::default(),
            bed: Heater::default(),
            chamber_object: None,
            chamber: Heater::default(),
            fan: 0.0,
            fans: BTreeMap::new(),
            pressure_advance: None,
            acceleration: None,
            homed_axes: String::new(),
            levelings: Vec::new(),
            speed: 1.0,
            flow: 1.0,
            afc: None,
            macros: Vec::new(),
            sensors: Vec::new(),
            pins: BTreeMap::new(),
        }
    }
}

/// What the Armored Turtle filament changer reports.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Afc {
    /// Such as "Box_Turtle Turtle_1".
    units: Vec<String>,
    order: Vec<String>,
    current: Option<String>,
    /// By object name, such as "AFC_BoxTurtle Turtle_1".
    unit_lanes: BTreeMap<String, Vec<String>>,
    extruders: BTreeMap<String, Option<String>>,
    lanes: BTreeMap<String, Lane>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Lane {
    pub unit: String,
    pub material: String,
    pub color: Option<u32>,
    pub weight: Option<f32>,
    /// The tools it stands in for, such as "T0", separated by commas. AFC 1.3 sends a
    /// list, as a lane can stand in for several tools; older versions one name.
    pub map: String,
    runout_lane: String,
    runout: String,
    status: String,
    load: bool,
    prep: bool,
    hub: bool,
    tool: bool,
}

impl Lane {
    pub fn has_filament(&self) -> bool {
        self.load || self.prep || self.hub || self.tool
    }

    /// Whether it stands in for the tool, such as "T0".
    pub fn maps(&self, tool: &str) -> bool {
        self.map
            .split(',')
            .any(|mapped| mapped.trim().eq_ignore_ascii_case(tool))
    }

    /// The lane that takes over when this one runs out.
    pub fn runout(&self) -> Option<&str> {
        [&self.runout_lane, &self.runout]
            .into_iter()
            .find(|lane| !lane.is_empty())
            .filter(|lane| !lane.eq_ignore_ascii_case("none"))
            .map(String::as_str)
    }

    fn apply(&mut self, update: &Map<String, Value>) {
        for (field, value) in update {
            let text = || value.as_str().unwrap_or_default().trim().to_owned();
            let flag = value.as_bool().unwrap_or_default();
            match field.as_str() {
                "unit" => self.unit = text(),
                "material" => self.material = text(),
                "color" => self.color = parse_color(&text()),
                "weight" => {
                    self.weight = value
                        .as_f64()
                        .or_else(|| value.as_str()?.trim().parse().ok())
                        .map(|weight| weight as f32);
                }
                "map" => {
                    self.map = match value.as_array() {
                        Some(tools) => {
                            let tools: Vec<_> = tools.iter().filter_map(Value::as_str).collect();
                            tools.join(",")
                        }
                        None => text(),
                    }
                }
                "runout_lane" => self.runout_lane = text(),
                "runout" => self.runout = text(),
                "status" => self.status = text(),
                "load" => self.load = flag,
                "prep" => self.prep = flag,
                "loaded_to_hub" => self.hub = flag,
                "tool_loaded" => self.tool = flag,
                _ => {}
            }
        }
    }
}

fn parse_color(text: &str) -> Option<u32> {
    let digits = text.trim_start_matches('#');
    // Some sources add transparency at the end.
    let digits = if digits.len() == 8 {
        digits.get(..6)?
    } else {
        digits
    };
    (digits.len() == 6)
        .then(|| u32::from_str_radix(digits, 16).ok())
        .flatten()
}

fn lane_name(object: &str) -> Option<&str> {
    LANE_PREFIXES
        .iter()
        .find_map(|prefix| object.strip_prefix(prefix))
}

fn names(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

impl Afc {
    pub fn lane(&self, name: &str) -> Option<&Lane> {
        self.lanes.get(name)
    }

    /// Whether the lane's filament is in the toolhead.
    pub fn is_loaded(&self, name: &str) -> bool {
        self.lane(name)
            .is_some_and(|lane| lane.tool || lane.status == "Tooled")
            || self.current.as_deref() == Some(name)
            || self
                .extruders
                .values()
                .any(|loaded| loaded.as_deref() == Some(name))
    }

    /// Units and the names of their lanes, in AFC's order.
    pub fn units(&self) -> Vec<(&str, Vec<&str>)> {
        let plain = |text: &str| text.replace('_', "").to_ascii_lowercase();
        let mut units = Vec::new();
        for full in &self.units {
            let (kind, name) = full.trim().split_once(' ').unwrap_or(("", full.trim()));
            // The unit "Box_Turtle Turtle_1" is the object "AFC_BoxTurtle Turtle_1".
            let listed = self.unit_lanes.iter().find(|(object, _)| {
                object.split_once(' ').is_some_and(|(prefix, rest)| {
                    rest == name && plain(prefix) == plain(&format!("AFC{kind}"))
                })
            });
            let lanes: Vec<&str> = match listed {
                Some((_, lanes)) => lanes.iter().map(String::as_str).collect(),
                None => self
                    .lanes
                    .iter()
                    .filter(|(_, lane)| lane.unit == name || lane.unit == *full)
                    .map(|(name, _)| name.as_str())
                    .collect(),
            };
            if !lanes.is_empty() {
                units.push((name, lanes));
            }
        }
        if units.is_empty() {
            let lanes: Vec<&str> = if self.order.is_empty() {
                self.lanes.keys().map(String::as_str).collect()
            } else {
                self.order.iter().map(String::as_str).collect()
            };
            if !lanes.is_empty() {
                units.push(("AFC", lanes));
            }
        }
        units
    }

    fn apply(&mut self, object: &str, update: &Map<String, Value>) {
        if object == "AFC" {
            for (field, value) in update {
                match field.as_str() {
                    "units" => self.units = names(value),
                    "lanes" => self.order = names(value),
                    "current_load" => self.current = value.as_str().map(str::to_owned),
                    _ => {}
                }
            }
        } else if let Some(name) = lane_name(object) {
            self.lanes.entry(name.to_owned()).or_default().apply(update);
        } else if object.starts_with("AFC_extruder ") {
            if let Some(loaded) = update.get("lane_loaded") {
                self.extruders
                    .insert(object.to_owned(), loaded.as_str().map(str::to_owned));
            }
        } else if let Some(lanes) = update.get("lanes").filter(|lanes| lanes.is_array()) {
            self.unit_lanes.insert(object.to_owned(), names(lanes));
        }
    }
}

/// Fans the user may want to see; a leading underscore hides one.
fn is_fan(object: &str) -> bool {
    object == "fan"
        || object.split_once(' ').is_some_and(|(kind, name)| {
            matches!(
                kind,
                "fan_generic" | "heater_fan" | "controller_fan" | "temperature_fan"
            ) && !name.starts_with('_')
        })
}

/// The object that best tells the chamber's temperature.
fn chamber(objects: &[String]) -> Option<&String> {
    ["heater_generic ", "temperature_sensor ", "temperature_fan "]
        .iter()
        .find_map(|kind| {
            objects.iter().find(|object| {
                object.strip_prefix(kind).is_some_and(|name| {
                    let name = name.to_ascii_lowercase();
                    name.contains("chamber") && !name.contains("mcu")
                })
            })
        })
}

/// Chooses what to follow from the objects the printer has. Only asking for the
/// fields in use keeps Moonraker's messages small enough for the device's memory.
pub fn subscription(objects: &[String]) -> String {
    let mut wanted = Map::new();
    let chamber = chamber(objects);
    for object in objects {
        let fields: &[&str] = match object.as_str() {
            "webhooks" => &["state", "state_message"],
            "print_stats" => &["state", "filename", "print_duration", "info"],
            "virtual_sdcard" => &["progress"],
            "extruder" => &["temperature", "target", "pressure_advance"],
            "heater_bed" => &["temperature", "target"],
            "toolhead" => &["max_accel", "homed_axes"],
            "gcode_move" => &["speed_factor", "extrude_factor"],
            "AFC" => &["units", "lanes", "current_load"],
            name if Some(object) == chamber => {
                if name.starts_with("temperature_sensor ") {
                    &["temperature"]
                } else if is_fan(name) {
                    &["temperature", "target", "speed"]
                } else {
                    &["temperature", "target"]
                }
            }
            name if is_fan(name) => &["speed"],
            name if name.starts_with("output_pin ") => &["value"],
            name if name.starts_with("led ") => &["color_data"],
            name if lane_name(name).is_some() => &[
                "unit",
                "material",
                "color",
                "weight",
                "map",
                "runout_lane",
                "runout",
                "status",
                "load",
                "prep",
                "loaded_to_hub",
                "tool_loaded",
            ],
            name if name.starts_with("AFC_extruder ") => &["lane_loaded"],
            // Other parts of AFC, such as hubs and buffers, have no lanes to tell.
            name if name.starts_with("AFC_")
                && !["AFC_hub ", "AFC_buffer ", "AFC_led ", "AFC_button "]
                    .iter()
                    .any(|prefix| name.starts_with(prefix)) =>
            {
                &["lanes"]
            }
            _ => continue,
        };
        wanted.insert(object.clone(), json!(fields));
    }
    json!({ "objects": wanted }).to_string()
}

#[derive(Default, Deserialize)]
#[serde(transparent)]
pub struct Update<'a>(#[serde(borrow)] HashMap<String, &'a RawValue>);

#[derive(Deserialize)]
struct Webhooks {
    state: Option<String>,
    state_message: Option<String>,
}

#[derive(Deserialize)]
struct PrintStats {
    state: Option<String>,
    filename: Option<String>,
    print_duration: Option<f32>,
    info: Option<PrintInfo>,
}

#[derive(Deserialize)]
struct PrintInfo {
    total_layer: Option<u32>,
    current_layer: Option<u32>,
}

#[derive(Deserialize)]
struct VirtualSdcard {
    progress: Option<f32>,
}

#[derive(Deserialize)]
struct HeaterUpdate {
    temperature: Option<f32>,
    target: Option<f32>,
}

#[derive(Deserialize)]
struct Extruder {
    pressure_advance: Option<f32>,
}

#[derive(Deserialize)]
struct Toolhead {
    max_accel: Option<f32>,
    homed_axes: Option<String>,
}

#[derive(Deserialize)]
struct Fan {
    speed: Option<f32>,
}

#[derive(Deserialize)]
struct Pin {
    value: Option<f32>,
}

#[derive(Deserialize)]
struct Led {
    color_data: Option<Vec<Vec<f32>>>,
}

#[derive(Deserialize)]
struct GcodeMove {
    speed_factor: Option<f32>,
    extrude_factor: Option<f32>,
}

fn set<T>(field: &mut T, value: Option<T>) {
    if let Some(value) = value {
        *field = value;
    }
}

impl Heater {
    fn apply(&mut self, update: HeaterUpdate) {
        if update.temperature.is_some() {
            self.temperature = update.temperature;
        }
        set(&mut self.target, update.target);
    }
}

/// One object with unexpected data shouldn't hide the others.
fn read<T: DeserializeOwned>(object: &str, value: &RawValue, apply: impl FnOnce(T)) {
    match serde_json::from_str(value.get()) {
        Ok(update) => apply(update),
        Err(error) => log::warn!("unexpected data for {object}: {error}"),
    }
}

impl Printer {
    /// What `subscription` will follow, so the UI knows before the first value.
    pub fn set_objects(&mut self, objects: &[String]) {
        self.chamber_object = chamber(objects).cloned();
        self.chamber = Heater::default();
        self.homed_axes.clear();
        self.fans.clear();
        self.macros = objects
            .iter()
            .filter_map(|object| object.strip_prefix("gcode_macro "))
            .filter(|name| !name.starts_with('_'))
            .map(str::to_owned)
            .collect();
        self.macros.sort();
        let has_macro = |command: &str| {
            self.macros
                .iter()
                .any(|name| name.eq_ignore_ascii_case(command))
        };
        let has_object = |name: &str| objects.iter().any(|object| object == name);
        self.levelings = [
            (Leveling::QuadGantry, "quad_gantry_level"),
            (Leveling::ZTilt, "z_tilt"),
            (Leveling::BedMesh, "bed_mesh"),
            (Leveling::BedTilt, "bed_tilt"),
            (Leveling::ScrewsTilt, "screws_tilt_adjust"),
            (Leveling::BedScrews, "bed_screws"),
            (Leveling::Delta, "delta_calibrate"),
        ]
        .into_iter()
        .filter_map(|(leveling, object)| {
            (has_object(object) || has_macro(leveling.command())).then_some(leveling)
        })
        .collect();
        self.pins.clear();
        self.sensors.clear();
        for object in objects {
            match object.split_once(' ') {
                Some((_, name)) if name.starts_with('_') => {}
                Some(("output_pin" | "fan_generic" | "temperature_fan", _)) => {
                    self.sensors.push(object.clone());
                }
                Some(("led", _)) => self
                    .sensors
                    .extend(LED_CHANNELS.map(|channel| format!("{object} {channel}"))),
                _ => {}
            }
        }
        self.sensors
            .sort_by_key(|sensor| sensor.to_ascii_lowercase());
        self.afc = objects
            .iter()
            .any(|object| object == "AFC")
            .then(Afc::default);
    }

    /// The current value of one of the `sensors`.
    pub fn sensor(&self, name: &str) -> Option<f32> {
        self.pins.get(name).or_else(|| self.fans.get(name)).copied()
    }

    pub fn is_printing(&self) -> bool {
        self.print_state == "printing"
    }

    pub fn is_homed(&self, axis: Axis) -> bool {
        self.homed_axes
            .chars()
            .any(|homed| homed.eq_ignore_ascii_case(&axis.letter()))
    }

    /// Moonraker only sends the fields that changed.
    pub fn apply(&mut self, update: &Update) {
        for (object, value) in &update.0 {
            if is_fan(object) {
                read(object, value, |fan: Fan| {
                    if let Some(speed) = fan.speed {
                        self.fans.insert(object.clone(), speed);
                        if object == "fan" {
                            self.fan = speed;
                        }
                    }
                });
            }
            match object.as_str() {
                "webhooks" => read(object, value, |webhooks: Webhooks| {
                    set(&mut self.klippy, webhooks.state);
                    set(&mut self.message, webhooks.state_message);
                }),
                "print_stats" => read(object, value, |stats: PrintStats| {
                    set(&mut self.print_state, stats.state);
                    set(&mut self.filename, stats.filename);
                    set(&mut self.print_duration, stats.print_duration);
                    if let Some(info) = stats.info {
                        self.layer = info.current_layer;
                        self.layers = info.total_layer;
                    }
                }),
                "virtual_sdcard" => read(object, value, |sdcard: VirtualSdcard| {
                    set(&mut self.progress, sdcard.progress);
                }),
                "extruder" => {
                    read(object, value, |heater| self.nozzle.apply(heater));
                    read(object, value, |extruder: Extruder| {
                        if extruder.pressure_advance.is_some() {
                            self.pressure_advance = extruder.pressure_advance;
                        }
                    });
                }
                "toolhead" => read(object, value, |toolhead: Toolhead| {
                    if toolhead.max_accel.is_some() {
                        self.acceleration = toolhead.max_accel;
                    }
                    set(&mut self.homed_axes, toolhead.homed_axes);
                }),
                "heater_bed" => read(object, value, |heater| self.bed.apply(heater)),
                "gcode_move" => read(object, value, |factors: GcodeMove| {
                    set(&mut self.speed, factors.speed_factor);
                    set(&mut self.flow, factors.extrude_factor);
                }),
                name if self.chamber_object.as_deref() == Some(name) => {
                    read(object, value, |heater| self.chamber.apply(heater));
                }
                name if name.starts_with("output_pin ") => read(object, value, |pin: Pin| {
                    if let Some(value) = pin.value {
                        self.pins.insert(object.clone(), value);
                    }
                }),
                name if name.starts_with("led ") => read(object, value, |led: Led| {
                    // All lights of one strip can differ; the first one counts.
                    for (channel, value) in LED_CHANNELS
                        .iter()
                        .zip(led.color_data.iter().flatten().next().into_iter().flatten())
                    {
                        self.pins.insert(format!("{object} {channel}"), *value);
                    }
                }),
                name if name.starts_with("AFC") => read(object, value, |update| {
                    self.afc.get_or_insert_default().apply(name, &update);
                }),
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn objects(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn subscribes_to_what_the_printer_has() {
        let objects = objects(&[
            "webhooks",
            "extruder",
            "gcode_macro PAUSE",
            "temperature_sensor chamber_mcu_temp",
            "temperature_fan chamber_fan",
            "toolhead",
            "AFC",
            "AFC_stepper lane1",
            "AFC_hub Turtle_1",
            "AFC_BoxTurtle Turtle_1",
        ]);
        let value: Value = serde_json::from_str(&subscription(&objects)).unwrap();
        let wanted: Vec<_> = value["objects"].as_object().unwrap().keys().collect();
        assert_eq!(
            wanted,
            [
                "AFC",
                "AFC_BoxTurtle Turtle_1",
                "AFC_stepper lane1",
                "extruder",
                "temperature_fan chamber_fan",
                "toolhead",
                "webhooks"
            ]
        );
        assert_eq!(
            value["objects"]["toolhead"],
            json!(["max_accel", "homed_axes"])
        );
        assert_eq!(value["objects"]["AFC_BoxTurtle Turtle_1"], json!(["lanes"]));
    }

    #[test]
    fn recognizes_leveling_objects_and_exact_macros_and_tracks_homing() {
        let mut printer = Printer::default();
        printer.set_objects(&objects(&[
            "quad_gantry_level",
            "z_tilt",
            "bed_mesh",
            "gcode_macro BED_TILT_CALIBRATE",
            "screws_tilt_adjust",
            "bed_screws",
            "gcode_macro LEVELING_WRAPPER",
        ]));
        assert_eq!(
            printer.levelings,
            [
                Leveling::QuadGantry,
                Leveling::ZTilt,
                Leveling::BedMesh,
                Leveling::BedTilt,
                Leveling::ScrewsTilt,
                Leveling::BedScrews,
            ]
        );

        printer.apply(&serde_json::from_str(r#"{"toolhead":{"homed_axes":"xz"}}"#).unwrap());
        assert!(printer.is_homed(Axis::X));
        assert!(!printer.is_homed(Axis::Y));
        assert!(printer.is_homed(Axis::Z));
        printer.apply(&serde_json::from_str(r#"{"toolhead":{"homed_axes":"y"}}"#).unwrap());
        assert!(!printer.is_homed(Axis::X));
        assert!(printer.is_homed(Axis::Y));
        assert!(!printer.is_homed(Axis::Z));
    }

    #[test]
    fn follows_fans() {
        let mut printer = Printer::default();
        printer.set_objects(&objects(&["fan", "temperature_fan chamber_fan"]));
        let text = r#"{"fan":{"speed":0.5},"temperature_fan chamber_fan":{"speed":1,"temperature":40.5},
            "temperature_fan _host":{"speed":1},"extruder":{"pressure_advance":0.04},"toolhead":{"max_accel":5000}}"#;
        printer.apply(&serde_json::from_str(text).unwrap());
        assert_eq!(printer.fans.len(), 2);
        assert_eq!(
            (printer.fan, printer.chamber.temperature),
            (0.5, Some(40.5))
        );
        assert_eq!(printer.pressure_advance, Some(0.04));
        assert_eq!(printer.acceleration, Some(5000.0));
    }

    #[test]
    fn follows_shortcut_sensors() {
        let mut printer = Printer::default();
        printer.set_objects(&objects(&["led case", "output_pin light", "output_pin _x"]));
        assert_eq!(printer.sensors.len(), 5);
        let text =
            r#"{"output_pin light":{"value":1.0},"led case":{"color_data":[[0.0,0.0,0.0,0.7]]}}"#;
        printer.apply(&serde_json::from_str(text).unwrap());
        assert_eq!(printer.sensor("output_pin light"), Some(1.0));
        assert_eq!(printer.sensor("led case white"), Some(0.7));
        assert_eq!(printer.sensor("fan_generic none"), None);
    }

    #[test]
    fn merges_filament_lanes() {
        let mut printer = Printer::default();
        printer.set_objects(&objects(&[
            "AFC",
            "gcode_macro _HIDDEN",
            "gcode_macro LIGHT",
        ]));
        assert_eq!(printer.macros, ["LIGHT"]);
        let mut apply = |text: &str| printer.apply(&serde_json::from_str(text).unwrap());
        apply(
            r##"{"AFC":{"units":["Box_Turtle Turtle_1"],"lanes":["lane1","lane2"],"current_load":null},
            "AFC_BoxTurtle Turtle_1":{"lanes":["lane2","lane1"]},
            "AFC_extruder extruder":{"lane_loaded":""},
            "AFC_stepper lane1":{"load":true,"prep":true,"material":"PETG","color":"#FF8000","weight":812.4,"map":"T0","runout_lane":"lane2"},
            "AFC_stepper lane2":{"load":false,"prep":false,"material":null,"color":"","weight":0,"map":["T1","T3"]}}"##,
        );
        apply(r#"{"AFC_extruder extruder":{"lane_loaded":"lane1"},"extruder":"broken"}"#);
        apply(r##"{"AFC_stepper lane1":{"weight":800,"color":"#FF8000FF"}}"##);
        let afc = printer.afc.unwrap();
        assert_eq!(afc.units(), [("Turtle_1", vec!["lane2", "lane1"])]);
        let lane = afc.lane("lane1").unwrap();
        assert_eq!(
            (lane.color, lane.weight, lane.material.as_str()),
            (Some(0xff8000), Some(800.0), "PETG")
        );
        assert_eq!(lane.runout(), Some("lane2"));
        assert!(lane.has_filament() && afc.is_loaded("lane1"));
        assert!(!afc.lane("lane2").unwrap().has_filament() && !afc.is_loaded("lane2"));
        // AFC 1.3 sends a list of tools.
        assert!(lane.maps("t0") && !lane.maps("T1"));
        let both = afc.lane("lane2").unwrap();
        assert!(both.maps("T1") && both.maps("T3") && both.map == "T1,T3");
    }

    #[test]
    fn heaters_heat_and_cool_outside_three_degrees() {
        let heater = |temperature, target| Heater {
            temperature: Some(temperature),
            target,
        };
        assert_eq!(heater(150.0, 240.0).trend(), Trend::Heating);
        assert_eq!(heater(237.5, 240.0).trend(), Trend::Steady);
        assert_eq!(heater(243.5, 240.0).trend(), Trend::Cooling);
        assert_eq!(heater(180.0, 0.0).trend(), Trend::Cooling);
        assert_eq!(heater(25.0, 0.0).trend(), Trend::Steady);
        assert_eq!(Heater::default().trend(), Trend::Steady);
    }
}
