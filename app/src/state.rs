use crate::{
    discover::Found,
    locale::tr,
    printer::{Axis, JogDirection, JogStep, Leveling, Printer},
    settings::Shortcut,
    simulation::Simulation,
};
use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex, MutexGuard};

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Wifi {
    /// Nothing is set up, or setup has paused reconnecting.
    #[default]
    Offline,
    Connecting,
    Connected {
        ssid: String,
        address: Ipv4Addr,
    },
    Failed(String),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Link {
    #[default]
    Connecting,
    Connected,
    Failed(String),
}

/// A printer's names as Moonraker tells them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Names {
    /// The one set in Mainsail, shown at its top left.
    pub mainsail: Option<String>,
    pub hostname: Option<String>,
}

impl Names {
    pub fn best(&self) -> Option<&str> {
        self.mainsail.as_deref().or(self.hostname.as_deref())
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub wifi: Wifi,
    pub link: Link,
    pub printer: Printer,
    pub setup: Setup,
    /// The printer in use.
    pub host: String,
    /// All saved printers, the one in use included.
    pub printers: Vec<String>,
    /// The action bar's macros for the printer in use.
    pub shortcuts: Vec<Shortcut>,
    /// What the printer in use calls itself.
    pub names: Names,
    /// The names of the saved printers, by address, as far as known.
    pub printer_names: BTreeMap<String, String>,
    /// What the printer said about a failed request.
    pub notice: Option<String>,
    /// The filament lanes being moved, with "load", "unload" or "eject".
    pub busy_lanes: Vec<(String, &'static str)>,
    /// Saving what was chosen in a lane's dialog.
    pub save: Save,
    pub simulation: Simulation,
    pub update: crate::update::Update,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Save {
    #[default]
    None,
    Running,
    Failed(String),
    Done,
}

/// Something the user asks the printer to do.
#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    Pause,
    Resume,
    Cancel,
    RestartFirmware,
    Heat {
        heater: &'static str,
        target: u32,
    },
    /// In percent.
    Speed(u32),
    Home,
    Jog {
        axis: Axis,
        direction: JogDirection,
        step: JogStep,
    },
    Level(Leveling),
    Macro(String),
    /// The object's name and percent.
    Fan(String, u32),
    Flow(u32),
    /// In thousandths.
    PressureAdvance(u32),
    Acceleration(u32),
    LoadLane(String),
    UnloadLane(String),
    EjectLane(String),
    EditLane {
        lane: String,
        material: String,
        color: u32,
        /// In grams.
        weight: Option<u32>,
    },
    /// The lane to continue with when the first one runs out, or "NONE".
    SetRunout(String, String),
    /// The file's path from the top folder.
    StartPrint(String),
    /// The lane a tool such as "T1" prints from. AFC gives the lane's old tool to the
    /// lane that had this one.
    MapLane(String, String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Network {
    pub ssid: String,
    /// In dBm: about -50 is strong, -80 weak.
    pub signal: i8,
    pub secured: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Setup {
    pub networks: Vec<Network>,
    pub scanning: bool,
    pub scan_error: Option<String>,
    pub printers: Vec<Found>,
    /// Set while searching, from 0 to 1.
    pub search_progress: Option<f32>,
    pub task: Task,
}

/// What setup is waiting for after the user chose a network or printer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Task {
    #[default]
    None,
    Running(String),
    Failed(String),
    Joined,
    Finished,
}

#[derive(Default)]
struct Inner {
    state: Mutex<State>,
    requests: Mutex<Vec<Request>>,
}

/// The latest state, written by the network threads and read by the UI. It holds
/// no queue, so a slow display can't make messages pile up in memory.
#[derive(Clone, Default)]
pub struct Shared(Arc<Inner>);

impl Shared {
    pub fn lock(&self) -> MutexGuard<'_, State> {
        lock(&self.0.state)
    }

    /// Passes a request to the Moonraker client. Without a connection it's dropped:
    /// acting on it minutes later would be a surprise.
    pub fn request(&self, request: Request) {
        let saves = matches!(request, Request::EditLane { .. } | Request::SetRunout(..));
        let mut state = self.lock();
        if matches!(
            request,
            Request::Home | Request::Jog { .. } | Request::Level(_)
        ) && !motion_allowed(&state, &request)
        {
            return;
        }
        if state.simulate_request(&request) {
            return;
        }
        let connected = state.link == Link::Connected;
        if saves {
            state.save = if connected {
                Save::Running
            } else {
                Save::Failed(tr("s_no_connection").into())
            };
        }
        drop(state);
        if connected {
            lock(&self.0.requests).push(request);
        }
    }

    pub fn take_requests(&self) -> Vec<Request> {
        std::mem::take(&mut *lock(&self.0.requests))
    }
}

fn motion_allowed(state: &State, request: &Request) -> bool {
    let printer = &state.printer;
    if state.link != Link::Connected
        || printer.klippy != "ready"
        || matches!(printer.print_state.as_str(), "printing" | "paused")
    {
        return false;
    }
    match request {
        Request::Home => true,
        Request::Jog { axis, .. } => printer.is_homed(*axis),
        Request::Level(leveling) => printer.levelings.contains(leveling),
        _ => true,
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gates_motion_requests_on_printer_state_homing_and_discovery() {
        let shared = Shared::default();
        let jog = Request::Jog {
            axis: Axis::X,
            direction: JogDirection::Positive,
            step: JogStep::One,
        };
        shared.request(jog.clone());
        assert!(shared.take_requests().is_empty());

        {
            let mut state = shared.lock();
            state.link = Link::Connected;
            state.printer.klippy = "ready".into();
            state.printer.levelings = vec![Leveling::QuadGantry];
        }
        shared.request(jog.clone());
        shared.request(Request::Level(Leveling::ZTilt));
        assert!(shared.take_requests().is_empty());

        shared.lock().printer.homed_axes = "x".into();
        shared.request(jog.clone());
        shared.request(Request::Home);
        shared.request(Request::Level(Leveling::QuadGantry));
        assert_eq!(
            shared.take_requests(),
            [
                jog.clone(),
                Request::Home,
                Request::Level(Leveling::QuadGantry),
            ]
        );

        shared.lock().printer.print_state = "paused".into();
        shared.request(jog.clone());
        shared.request(Request::Home);
        shared.request(Request::Level(Leveling::QuadGantry));
        assert!(shared.take_requests().is_empty());

        shared.lock().printer.print_state.clear();
        shared.lock().link = Link::Failed("offline".into());
        shared.request(Request::Home);
        assert!(shared.take_requests().is_empty());
    }
}
