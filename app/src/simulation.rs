//! Pretend printer states for trying the interface, as on Moondash's developer page.
//! While one runs, the printer shown is a copy that the user's requests change: none
//! of them reach the real printer.

use crate::{
    locale::{tr, tr_with},
    printer::{Printer, Update},
    state::{Link, Request, Save, State},
};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const TICK: Duration = Duration::from_secs(1);
/// How long loading, unloading and ejecting take.
const MOVE_TIME: Duration = Duration::from_secs(2);
const FILE: &str = "moondash_simulation.gcode";
/// A print of 10 minutes with 20 layers that starts again at the end.
const PRINT_SECONDS: f32 = 600.0;
const LAYERS: u32 = 20;
const ROOM_TEMPERATURE: f32 = 23.0;
const UNITS: [&str; 2] = ["Turtle_1", "Turtle_2"];
/// Name, unit, color, material and grams.
const LANES: [(&str, usize, &str, &str, f32); 8] = [
    ("lane1", 0, "#D32F2F", "PLA", 860.0),
    ("lane2", 0, "#1E88E5", "PETG", 412.0),
    ("lane3", 0, "", "", 0.0),
    ("lane4", 0, "#F5F5F5", "ABS", 1000.0),
    ("lane5", 1, "#212121", "ASA", 655.0),
    ("lane6", 1, "#FDD835", "TPU", 230.0),
    ("lane7", 1, "", "", 0.0),
    ("lane8", 1, "#43A047", "PLA", 990.0),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scenario {
    Print,
    Afc,
    /// Klipper stops with an error.
    Error,
    /// The connection to Moonraker is lost.
    Offline,
}

impl Scenario {
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "print" => Self::Print,
            "afc" => Self::Afc,
            "error" => Self::Error,
            "offline" => Self::Offline,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Simulation {
    /// What the printer reports meanwhile. Set while anything is simulated.
    real: Option<Box<(Link, Printer)>>,
    /// Seconds printed so far.
    print: Option<f32>,
    afc: bool,
    error: bool,
    offline: bool,
    last_tick: Option<Instant>,
    /// Lanes being moved: when that's done, the lane and "load", "unload" or "eject".
    moves: Vec<(Instant, String, &'static str)>,
}

/// Changes the printer as Moonraker's updates would.
fn patch(printer: &mut Printer, update: &Value) {
    let text = update.to_string();
    match serde_json::from_str::<Update>(&text) {
        Ok(update) => printer.apply(&update),
        Err(error) => log::warn!("simulation: {error}"),
    }
}

fn lane_object(name: &str) -> String {
    format!("AFC_stepper {name}")
}

impl State {
    pub fn is_simulating(&self) -> bool {
        self.simulation.real.is_some()
    }

    pub fn simulates(&self, scenario: Scenario) -> bool {
        let simulation = &self.simulation;
        match scenario {
            Scenario::Print => simulation.print.is_some(),
            Scenario::Afc => simulation.afc,
            Scenario::Error => simulation.error,
            Scenario::Offline => simulation.offline,
        }
    }

    /// Where the Moonraker client keeps what the printer reports.
    pub fn live(&mut self) -> (&mut Link, &mut Printer) {
        match &mut self.simulation.real {
            Some(real) => (&mut real.0, &mut real.1),
            None => (&mut self.link, &mut self.printer),
        }
    }

    /// Starts or stops one scenario. Nothing starts while the printer really prints.
    pub fn toggle_simulation(&mut self, scenario: Scenario) {
        if !self.is_simulating() {
            if matches!(self.printer.print_state.as_str(), "printing" | "paused") {
                self.notice = Some(tr("dev_busy").into());
                return;
            }
            log::info!("simulation started");
            let link = std::mem::replace(&mut self.link, Link::Connected);
            self.simulation.real = Some(Box::new((link, self.printer.clone())));
            self.simulation.last_tick = Some(Instant::now());
            let printer = &mut self.printer;
            printer.klippy = "ready".into();
            printer.message.clear();
            printer.print_state = "standby".into();
            printer.nozzle.temperature.get_or_insert(ROOM_TEMPERATURE);
            printer.bed.temperature.get_or_insert(ROOM_TEMPERATURE);
            self.busy_lanes.clear();
            self.save = Save::None;
        }
        let on = !self.simulates(scenario);
        match scenario {
            Scenario::Print if on => self.start_print(FILE),
            Scenario::Print => self.stop_print(),
            Scenario::Afc => {
                self.simulation.afc = on;
                self.simulation.moves.clear();
                self.busy_lanes.clear();
                if on {
                    self.fill_afc();
                } else {
                    self.printer.afc = self.real_printer().and_then(|real| real.afc.clone());
                }
            }
            Scenario::Error => {
                self.simulation.error = on;
                if on {
                    self.stop_print();
                    self.printer.klippy = "shutdown".into();
                    self.printer.message = tr("dev_error_message").into();
                } else {
                    self.printer.klippy = "ready".into();
                    self.printer.message.clear();
                }
            }
            Scenario::Offline => {
                self.simulation.offline = on;
                self.link = if on {
                    Link::Failed(tr("e_lost").into())
                } else {
                    Link::Connected
                };
            }
        }
        self.end_if_idle();
    }

    fn end_if_idle(&mut self) {
        let simulation = &self.simulation;
        if simulation.print.is_none() && !simulation.afc && !simulation.error && !simulation.offline
        {
            self.end_simulation();
        }
    }

    fn real_printer(&self) -> Option<&Printer> {
        self.simulation.real.as_deref().map(|(_, printer)| printer)
    }

    fn end_simulation(&mut self) {
        if let Some(real) = self.simulation.real.take() {
            log::info!("simulation stopped");
            (self.link, self.printer) = *real;
        }
        self.simulation = Simulation::default();
        self.busy_lanes.clear();
        self.save = Save::None;
    }

    fn start_print(&mut self, file: &str) {
        self.simulation.print = Some(0.0);
        let printer = &mut self.printer;
        printer.print_state = "printing".into();
        printer.filename = file.into();
        printer.print_duration = 0.0;
        printer.progress = 0.0;
        printer.layer = Some(1);
        printer.layers = Some(LAYERS);
        for (heater, target) in [(&mut printer.nozzle, 240.0), (&mut printer.bed, 80.0)] {
            if heater.target == 0.0 {
                heater.target = target;
            }
        }
    }

    fn stop_print(&mut self) {
        if self.simulation.print.take().is_some() {
            let printer = &mut self.printer;
            printer.print_state = "cancelled".into();
            printer.nozzle.target = 0.0;
            printer.bed.target = 0.0;
        }
    }

    fn fill_afc(&mut self) {
        let printer = &mut self.printer;
        printer.afc = None;
        let mut update = serde_json::Map::new();
        update.insert(
            "AFC".into(),
            json!({
                "units": UNITS.map(|unit| format!("Box_Turtle {unit}")),
                "lanes": LANES.map(|(name, ..)| name),
                "current_load": "lane1",
            }),
        );
        for (index, unit) in UNITS.iter().enumerate() {
            let lanes: Vec<_> = LANES
                .iter()
                .filter(|lane| lane.1 == index)
                .map(|lane| lane.0)
                .collect();
            update.insert(format!("AFC_BoxTurtle {unit}"), json!({ "lanes": lanes }));
        }
        for (name, unit, color, material, weight) in LANES {
            let filled = !material.is_empty();
            update.insert(
                lane_object(name),
                json!({
                    "unit": UNITS[unit],
                    "color": color,
                    "material": material,
                    "weight": if filled { Some(weight) } else { None },
                    "prep": filled,
                    "load": filled,
                    "tool_loaded": name == "lane1",
                    "status": if name == "lane1" { "Tooled" } else if filled { "Loaded" } else { "None" },
                    "map": format!("T{}", &name[4..].parse::<u32>().unwrap_or(1) - 1),
                    "runout_lane": "NONE",
                }),
            );
        }
        patch(printer, &Value::Object(update));
    }

    /// Puts a spool without a color into the first empty lane, as Spoolman would,
    /// which opens the lane's dialog.
    pub fn insert_filament(&mut self) {
        let Some(afc) = self.printer.afc.as_ref().filter(|_| self.simulation.afc) else {
            return;
        };
        let units = afc.units();
        let empty = units
            .iter()
            .flat_map(|(_, lanes)| lanes)
            .find(|name| afc.lane(name).is_some_and(|lane| !lane.has_filament()));
        if let Some(name) = empty.map(|name| name.to_string()) {
            let update = json!({ lane_object(&name): {
                "prep": true, "load": true, "status": "Loaded",
                "material": "PLA", "weight": 1000, "color": "",
            }});
            patch(&mut self.printer, &update);
        }
    }

    /// Lets time pass; called often, it only acts about once a second.
    pub fn tick_simulation(&mut self) {
        let Some(last) = self.simulation.last_tick else {
            return;
        };
        let now = Instant::now();
        while let Some(index) = self.simulation.moves.iter().position(|(at, ..)| *at <= now) {
            let (_, lane, kind) = self.simulation.moves.remove(index);
            self.busy_lanes.retain(|(busy, _)| *busy != lane);
            self.finish_move(&lane, kind);
        }
        let real_prints = self
            .real_printer()
            .is_some_and(|real| matches!(real.print_state.as_str(), "printing" | "paused"));
        if real_prints {
            self.end_simulation();
            self.notice = Some(tr("dev_ended").into());
            return;
        }
        let passed = now.duration_since(last);
        if passed < TICK {
            return;
        }
        self.simulation.last_tick = Some(now);
        let seconds = passed.as_secs_f32();
        let printer = &mut self.printer;
        for heater in [&mut printer.nozzle, &mut printer.bed] {
            let goal = if heater.target > 0.0 {
                heater.target
            } else {
                ROOM_TEMPERATURE
            };
            let now = heater.temperature.unwrap_or(ROOM_TEMPERATURE);
            // Close in by about a tenth each second, the last bit at once.
            let next = now + (goal - now) * (1.0 - (-seconds / 10.0).exp());
            heater.temperature = Some(if (goal - next).abs() < 0.5 {
                goal
            } else {
                next
            });
        }
        if let Some(printed) = &mut self.simulation.print
            && printer.print_state == "printing"
        {
            *printed = (*printed + seconds * printer.speed) % PRINT_SECONDS;
            let progress = *printed / PRINT_SECONDS;
            printer.progress = progress;
            printer.print_duration = *printed;
            printer.layer = Some(((progress * LAYERS as f32) as u32 + 1).min(LAYERS));
        }
    }

    fn finish_move(&mut self, lane: &str, kind: &str) {
        let Some(afc) = &self.printer.afc else { return };
        let mut update = serde_json::Map::new();
        let mut set = |name: &str, fields: Value| {
            update.insert(lane_object(name), fields);
        };
        match kind {
            "load" => {
                for (_, lanes) in afc.units() {
                    for other in lanes.into_iter().filter(|other| afc.is_loaded(other)) {
                        set(other, json!({ "tool_loaded": false, "status": "Loaded" }));
                    }
                }
                set(lane, json!({ "tool_loaded": true, "status": "Tooled" }));
                update.insert("AFC".into(), json!({ "current_load": lane }));
            }
            "unload" => {
                set(lane, json!({ "tool_loaded": false, "status": "Loaded" }));
                update.insert("AFC".into(), json!({ "current_load": null }));
            }
            _ => {
                set(
                    lane,
                    json!({
                        "prep": false, "load": false, "loaded_to_hub": false, "tool_loaded": false,
                        "status": "None", "material": "", "color": "", "weight": null,
                    }),
                );
                if afc.is_loaded(lane) {
                    update.insert("AFC".into(), json!({ "current_load": null }));
                }
            }
        }
        patch(&mut self.printer, &Value::Object(update));
    }

    /// Does what the printer would. Returns whether it was simulated.
    pub(crate) fn simulate_request(&mut self, request: &Request) -> bool {
        if !self.is_simulating() {
            return false;
        }
        let saves = matches!(request, Request::EditLane { .. } | Request::SetRunout(..));
        if self.simulation.offline {
            if saves {
                self.save = Save::Failed(tr("s_no_connection").into());
            }
            return true;
        }
        log::info!("simulated request: {request:?}");
        let printer = &mut self.printer;
        let printing = self.simulation.print.is_some();
        match request {
            Request::Pause if printing => printer.print_state = "paused".into(),
            Request::Resume if printing => printer.print_state = "printing".into(),
            Request::Pause | Request::Resume => {}
            Request::Cancel => self.stop_print(),
            Request::StartPrint(file) => {
                if !printing && printer.klippy == "ready" {
                    self.start_print(file);
                }
            }
            Request::RestartFirmware => {
                self.simulation.error = false;
                printer.klippy = "ready".into();
                printer.message.clear();
            }
            Request::Heat { heater, target } => {
                let heater = if *heater == "extruder" {
                    &mut printer.nozzle
                } else {
                    &mut printer.bed
                };
                heater.target = *target as f32;
            }
            Request::Speed(percent) => printer.speed = *percent as f32 / 100.0,
            Request::Home | Request::Jog { .. } | Request::Level(_) => {}
            Request::Flow(percent) => printer.flow = *percent as f32 / 100.0,
            Request::PressureAdvance(thousandths) => {
                printer.pressure_advance = Some(*thousandths as f32 / 1000.0);
            }
            Request::Acceleration(value) => printer.acceleration = Some(*value as f32),
            Request::Fan(object, percent) => {
                let speed = *percent as f32 / 100.0;
                printer.fans.insert(object.clone(), speed);
                if object == "fan" {
                    printer.fan = speed;
                }
            }
            Request::Macro(name) => self.notice = Some(tr_with("dev_macro", name)),
            Request::LoadLane(lane) | Request::UnloadLane(lane) | Request::EjectLane(lane) => {
                let kind = match request {
                    Request::LoadLane(_) => "load",
                    Request::UnloadLane(_) => "unload",
                    _ => "eject",
                };
                self.busy_lanes.push((lane.clone(), kind));
                let done = Instant::now() + MOVE_TIME;
                self.simulation.moves.push((done, lane.clone(), kind));
            }
            Request::EditLane {
                lane,
                material,
                color,
                weight,
            } => {
                let update = json!({ lane_object(lane): {
                    "material": material, "color": format!("#{color:06X}"), "weight": weight,
                }});
                patch(printer, &update);
                self.save = Save::Done;
            }
            Request::MapLane(lane, tool) => {
                if let Some(afc) = &printer.afc {
                    let old = afc
                        .lane(lane)
                        .map(|lane| lane.map.clone())
                        .unwrap_or_default();
                    let mut update = json!({ lane_object(lane): { "map": tool } });
                    let units = afc.units();
                    let names = units.iter().flat_map(|(_, lanes)| lanes);
                    for other in names.filter(|other| **other != lane.as_str()) {
                        if afc.lane(other).is_some_and(|other| other.maps(tool)) {
                            update[lane_object(other)] = json!({ "map": old });
                        }
                    }
                    patch(printer, &update);
                }
            }
            Request::SetRunout(lane, runout) => {
                patch(
                    printer,
                    &json!({ lane_object(lane): { "runout_lane": runout } }),
                );
                self.save = Save::Done;
            }
        }
        self.end_if_idle();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Shared;

    fn connected() -> Shared {
        let shared = Shared::default();
        {
            let mut state = shared.lock();
            state.link = Link::Connected;
            state.printer.klippy = "ready".into();
            state.printer.print_state = "standby".into();
        }
        shared
    }

    #[test]
    fn simulated_requests_never_reach_the_printer() {
        let shared = connected();
        shared.lock().toggle_simulation(Scenario::Print);
        shared.request(Request::Pause);
        shared.request(Request::Heat {
            heater: "extruder",
            target: 200,
        });
        assert!(shared.take_requests().is_empty());
        {
            let state = shared.lock();
            assert_eq!(state.printer.print_state, "paused");
            assert_eq!(state.printer.nozzle.target, 200.0);
        }
        // What the printer reports meanwhile is kept apart and comes back.
        shared.lock().live().1.bed.target = 55.0;
        assert_eq!(shared.lock().printer.bed.target, 80.0);
        shared.lock().toggle_simulation(Scenario::Print);
        let state = shared.lock();
        assert!(!state.is_simulating());
        assert_eq!(state.printer.print_state, "standby");
        assert_eq!(state.printer.bed.target, 55.0);
        drop(state);
        shared.request(Request::Pause);
        assert_eq!(shared.take_requests(), [Request::Pause]);
    }

    #[test]
    fn refuses_to_start_during_a_real_print_and_ends_when_one_starts() {
        let shared = connected();
        shared.lock().printer.print_state = "printing".into();
        shared.lock().toggle_simulation(Scenario::Afc);
        assert!(!shared.lock().is_simulating());
        shared.lock().printer.print_state = "standby".into();
        shared.lock().toggle_simulation(Scenario::Afc);
        assert!(shared.lock().is_simulating());
        shared.lock().live().1.print_state = "printing".into();
        shared.lock().tick_simulation();
        let state = shared.lock();
        assert!(!state.is_simulating());
        assert!(state.printer.afc.is_none());
        assert!(state.notice.is_some());
    }

    #[test]
    fn simulates_afc_lanes() {
        let shared = connected();
        shared.lock().toggle_simulation(Scenario::Afc);
        {
            let state = shared.lock();
            let afc = state.printer.afc.as_ref().unwrap();
            let units = afc.units();
            assert_eq!(units.len(), 2);
            assert_eq!(units[1].1, ["lane5", "lane6", "lane7", "lane8"]);
            assert!(afc.is_loaded("lane1"));
            assert!(!afc.lane("lane3").unwrap().has_filament());
        }
        shared.request(Request::LoadLane("lane2".into()));
        shared.request(Request::EditLane {
            lane: "lane4".into(),
            material: "PETG".into(),
            color: 0x00ff00,
            weight: Some(500),
        });
        shared.lock().insert_filament();
        {
            let mut state = shared.lock();
            assert_eq!(state.busy_lanes, [("lane2".to_owned(), "load")]);
            assert_eq!(state.save, Save::Done);
            let lane = state.printer.afc.as_ref().unwrap().lane("lane4").unwrap();
            assert_eq!(
                (lane.material.as_str(), lane.color),
                ("PETG", Some(0x00ff00))
            );
            let lane = state.printer.afc.as_ref().unwrap().lane("lane3").unwrap();
            assert!(lane.has_filament() && lane.color.is_none());
            state.simulation.moves[0].0 = Instant::now();
        }
        shared.lock().tick_simulation();
        let state = shared.lock();
        let afc = state.printer.afc.as_ref().unwrap();
        assert!(state.busy_lanes.is_empty());
        assert!(afc.is_loaded("lane2") && !afc.is_loaded("lane1"));
    }

    #[test]
    fn errors_and_lost_connections() {
        let shared = connected();
        shared.lock().toggle_simulation(Scenario::Error);
        assert_eq!(shared.lock().printer.klippy, "shutdown");
        shared.lock().toggle_simulation(Scenario::Offline);
        shared.lock().toggle_simulation(Scenario::Offline);
        shared.request(Request::RestartFirmware);
        // That was all there was to simulate.
        assert!(!shared.lock().is_simulating());
        shared.lock().toggle_simulation(Scenario::Offline);
        assert!(matches!(shared.lock().link, Link::Failed(_)));
        shared.request(Request::Speed(50));
        assert_eq!(shared.lock().printer.speed, 1.0);
        assert!(shared.take_requests().is_empty());
        shared.lock().toggle_simulation(Scenario::Offline);
        assert_eq!(shared.lock().link, Link::Connected);
        assert!(!shared.lock().is_simulating());
    }
}
