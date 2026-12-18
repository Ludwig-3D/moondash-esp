//! Runs everything that takes time, one thing after another, on its own thread:
//! joining Wi-Fi, searching for printers and starting the Moonraker client.

use crate::{
    discover::{self, Found},
    locale::{self, tr, tr_with},
    moonraker::{self, Client},
    printer::Printer,
    settings::{Endpoint, MAX_PRINTERS, Rotation, Settings, Shortcut},
    state::{Link, Network, Shared, Task, Wifi},
};
use std::{
    io,
    net::Ipv4Addr,
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    thread,
    time::Duration,
};

const CHECK_INTERVAL: Duration = Duration::from_secs(2);
const STACK_SIZE: usize = if cfg!(target_os = "espidf") {
    12 * 1024
} else {
    1024 * 1024
};
const MAX_NETWORKS: usize = 24;

pub trait WifiDriver: Send {
    fn scan(&mut self) -> Result<Vec<Network>, String>;
    /// Joins a network and waits for an address.
    fn join(&mut self, ssid: &str, password: &str) -> Result<(), String>;
    /// The own address while connected.
    fn address(&mut self) -> Option<Ipv4Addr>;
}

pub trait Store: Send {
    fn save(&mut self, settings: &Settings) -> Result<(), String>;
    /// Restarts the device.
    fn restart(&mut self);
}

pub enum Command {
    /// Also stops reconnecting to the saved network, which would block scanning.
    ScanWifi,
    Join {
        ssid: String,
        password: String,
    },
    FindPrinters,
    /// `force` skips the check, for a printer that is turned off.
    UsePrinter {
        host: String,
        force: bool,
    },
    /// Switches to a saved printer.
    SwitchPrinter(String),
    ForgetPrinter(String),
    /// Remembers what a saved printer calls itself.
    NamePrinter {
        host: String,
        name: String,
    },
    SetupClosed,
    SetLanguage(String),
    SetDisplay {
        brightness: u8,
        sleep_minutes: u8,
    },
    SetRotation(Rotation),
    SetCameraFps(u8),
    SetTheme {
        light: bool,
        accent: u32,
    },
    SetShortcuts(Vec<Shortcut>),
    Restart,
    /// Forgets all settings and restarts.
    Reset,
}

pub fn start(
    mut settings: Settings,
    shared: Shared,
    wifi: Box<dyn WifiDriver>,
    store: Box<dyn Store>,
) -> io::Result<Sender<Command>> {
    let (sender, commands) = mpsc::channel();
    locale::select(&settings.language);
    settings.migrate();
    {
        let mut state = shared.lock();
        state.host = settings.host.clone();
        state.printers = settings.saved_printers();
        state.shortcuts = settings.active_shortcuts();
        state.printer_names = settings.printer_names.clone();
    }
    let controller = Controller {
        settings,
        shared,
        wifi,
        store,
        commands,
        next: None,
        paused: false,
        client: None,
    };
    thread::Builder::new()
        .name("controller".into())
        .stack_size(STACK_SIZE)
        .spawn(move || controller.run())?;
    Ok(sender)
}

struct Controller {
    settings: Settings,
    shared: Shared,
    wifi: Box<dyn WifiDriver>,
    store: Box<dyn Store>,
    commands: Receiver<Command>,
    /// A command that interrupted a search.
    next: Option<Command>,
    paused: bool,
    client: Option<Client>,
}

impl Controller {
    fn run(mut self) {
        let mut stack = usize::MAX;
        self.keep_connected();
        loop {
            let command = match self.next.take() {
                Some(command) => Some(command),
                None => match self.commands.recv_timeout(CHECK_INTERVAL) {
                    Ok(command) => Some(command),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => return,
                },
            };
            match command {
                Some(Command::ScanWifi) => self.scan(),
                Some(Command::Join { ssid, password }) => self.join(ssid, password),
                Some(Command::FindPrinters) => self.find_printers(),
                Some(Command::UsePrinter { host, force }) => self.use_printer(host, force),
                Some(Command::SwitchPrinter(host)) => self.switch_printer(host),
                Some(Command::ForgetPrinter(host)) => self.forget_printer(&host),
                Some(Command::NamePrinter { host, name }) => {
                    if self.settings.saved_printers().contains(&host)
                        && self.settings.printer_names.get(&host) != Some(&name)
                    {
                        self.settings.printer_names.insert(host, name);
                        self.save();
                        self.shared.lock().printer_names = self.settings.printer_names.clone();
                    }
                }
                Some(Command::SetupClosed) => self.paused = false,
                Some(Command::SetLanguage(language)) => {
                    locale::select(&language);
                    self.settings.language = language;
                    self.save();
                }
                Some(Command::SetDisplay {
                    brightness,
                    sleep_minutes,
                }) => {
                    self.settings.brightness = brightness;
                    self.settings.sleep_minutes = sleep_minutes;
                    self.save();
                }
                Some(Command::SetRotation(rotation)) => {
                    self.settings.rotation = rotation;
                    self.save();
                }
                Some(Command::SetCameraFps(fps)) => {
                    self.settings.camera_fps = fps;
                    self.save();
                }
                Some(Command::SetTheme { light, accent }) => {
                    self.settings.light = light;
                    self.settings.accent = accent;
                    self.save();
                }
                Some(Command::SetShortcuts(shortcuts)) => {
                    let host = self.settings.host.clone();
                    self.shared.lock().shortcuts.clone_from(&shortcuts);
                    self.settings.printer_shortcuts.insert(host, shortcuts);
                    self.save();
                }
                Some(Command::Restart) => self.store.restart(),
                Some(Command::Reset) => {
                    self.settings = Settings::default();
                    if self.save() {
                        self.store.restart();
                    }
                }
                None => {}
            }
            self.keep_connected();
            let left = crate::stack_left();
            if left < stack {
                stack = left;
                log::info!("controller: stack {left}");
            }
        }
    }

    fn save(&mut self) -> bool {
        let result = self.store.save(&self.settings);
        if let Err(error) = &result {
            log::error!("{error}");
            self.shared.lock().notice = Some(error.clone());
        }
        result.is_ok()
    }

    fn keep_connected(&mut self) {
        if let Some(address) = self.wifi.address() {
            self.shared.lock().wifi = Wifi::Connected {
                ssid: self.settings.ssid.clone(),
                address,
            };
            self.start_client();
            return;
        }
        if self.paused || self.settings.ssid.is_empty() {
            self.shared.lock().wifi = Wifi::Offline;
            return;
        }
        self.shared.lock().wifi = Wifi::Connecting;
        let joined = self.wifi.join(&self.settings.ssid, &self.settings.password);
        match joined {
            Ok(()) => {
                if let Some(address) = self.wifi.address() {
                    self.shared.lock().wifi = Wifi::Connected {
                        ssid: self.settings.ssid.clone(),
                        address,
                    };
                    self.start_client();
                }
            }
            Err(error) => {
                log::warn!("Wi-Fi: {error}");
                self.shared.lock().wifi = Wifi::Failed(error);
            }
        }
    }

    /// The client reconnects by itself once it runs.
    fn start_client(&mut self) {
        if self.client.is_some() || self.settings.host.is_empty() {
            return;
        }
        let started = Endpoint::parse(&self.settings.host).and_then(|endpoint| {
            moonraker::start(endpoint, self.shared.clone()).map_err(|error| error.to_string())
        });
        match started {
            Ok(client) => self.client = Some(client),
            Err(error) => {
                log::error!("Moonraker client: {error}");
                *self.shared.lock().live().0 = Link::Failed(error);
            }
        }
    }

    fn scan(&mut self) {
        self.paused = true;
        self.shared.lock().setup.scanning = true;
        let result = self.wifi.scan();
        let mut state = self.shared.lock();
        state.setup.scanning = false;
        match result {
            Ok(networks) => {
                state.setup.networks = tidy(networks);
                state.setup.scan_error = None;
            }
            Err(error) => {
                log::warn!("Wi-Fi scan: {error}");
                state.setup.scan_error = Some(tr("scan_failed").into());
            }
        }
    }

    fn join(&mut self, ssid: String, password: String) {
        self.paused = true;
        self.shared.lock().setup.task = Task::Running(tr_with("connecting_to", &ssid));
        let mut settings = self.settings.clone();
        settings.ssid = ssid;
        settings.password = password;
        let result = settings
            .validate_wifi()
            .and_then(|()| self.wifi.join(&settings.ssid, &settings.password))
            .and_then(|()| self.store.save(&settings));
        let task = match result {
            Ok(()) => {
                self.settings = settings;
                self.paused = false;
                Task::Joined
            }
            Err(error) => Task::Failed(error),
        };
        // The network has to be known as connected before setup moves on.
        if task == Task::Joined {
            self.keep_connected();
        }
        self.shared.lock().setup.task = task;
    }

    fn find_printers(&mut self) {
        let Some(address) = self.wifi.address() else {
            self.shared.lock().setup.printers.clear();
            return;
        };
        {
            let setup = &mut self.shared.lock().setup;
            setup.printers.clear();
            setup.search_progress = Some(0.0);
        }
        let Self {
            shared,
            commands,
            next,
            ..
        } = self;
        discover::search(
            address,
            |found| {
                let printers = &mut shared.lock().setup.printers;
                printers.push(found);
                printers.sort_by(|a, b| {
                    a.host
                        .len()
                        .cmp(&b.host.len())
                        .then_with(|| a.host.cmp(&b.host))
                });
            },
            // Whole percents, so the display isn't redrawn for nothing.
            |part| shared.lock().setup.search_progress = Some((part * 100.0).floor() / 100.0),
            || {
                if next.is_none() {
                    *next = commands.try_recv().ok();
                }
                next.is_some()
            },
        );
        self.shared.lock().setup.search_progress = None;
    }

    fn use_printer(&mut self, host: String, force: bool) {
        let host = host.trim().to_owned();
        self.shared.lock().setup.task = Task::Running(tr_with("checking", &host));
        let result = if force {
            Endpoint::parse(&host).map(drop)
        } else {
            discover::check(&host).and_then(|Found { allowed, .. }| {
                allowed.then_some(()).ok_or_else(|| tr("refused").into())
            })
        };
        let result = result.and_then(|()| self.use_host(host));
        self.shared.lock().setup.task = match result {
            Ok(()) => Task::Finished,
            Err(error) => Task::Failed(error),
        };
    }
}

impl Controller {
    /// Saves `host` as the printer in use and among the saved ones, and connects to it.
    fn use_host(&mut self, host: String) -> Result<(), String> {
        let mut settings = self.settings.clone();
        let mut printers = settings.saved_printers();
        if !printers.contains(&host) {
            if printers.len() >= MAX_PRINTERS {
                return Err(tr("printers_full").into());
            }
            printers.push(host.clone());
        }
        settings.printers = printers;
        settings.host = host;
        self.store.save(&settings)?;
        self.settings = settings;
        self.client = None;
        let mut state = self.shared.lock();
        let (link, printer) = state.live();
        *link = Link::Connecting;
        *printer = Printer::default();
        state.host = self.settings.host.clone();
        state.printers = self.settings.saved_printers();
        state.shortcuts = self.settings.active_shortcuts();
        state.printer_names = self.settings.printer_names.clone();
        state.names = Default::default();
        drop(state);
        self.start_client();
        Ok(())
    }

    fn switch_printer(&mut self, host: String) {
        if host == self.settings.host || !self.settings.saved_printers().contains(&host) {
            return;
        }
        if let Err(error) = self.use_host(host) {
            log::error!("{error}");
            self.shared.lock().notice = Some(error);
        }
    }

    /// The printer in use can't be forgotten; switch to another one first.
    fn forget_printer(&mut self, host: &str) {
        if host == self.settings.host {
            return;
        }
        self.settings.printers = self.settings.saved_printers();
        self.settings.printers.retain(|saved| saved != host);
        self.settings.printer_shortcuts.remove(host);
        self.settings.printer_names.remove(host);
        self.save();
        let mut state = self.shared.lock();
        state.printers = self.settings.saved_printers();
        state.printer_names = self.settings.printer_names.clone();
    }
}

/// One entry per name, strongest first. Hidden networks have no name.
fn tidy(mut networks: Vec<Network>) -> Vec<Network> {
    networks.retain(|network| !network.ssid.trim_matches('\0').is_empty());
    networks.sort_by(|a, b| b.signal.cmp(&a.signal).then_with(|| a.ssid.cmp(&b.ssid)));
    let mut unique: Vec<Network> = Vec::new();
    for network in networks {
        if unique.len() < MAX_NETWORKS && !unique.iter().any(|other| other.ssid == network.ssid) {
            unique.push(network);
        }
    }
    unique
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::State;
    use std::{
        net::TcpListener,
        sync::{Arc, Mutex},
        time::Instant,
    };

    #[derive(Default)]
    struct FakeWifi(bool);

    impl WifiDriver for FakeWifi {
        fn scan(&mut self) -> Result<Vec<Network>, String> {
            Ok([("Far", -80), ("Home", -70), ("", -20), ("Home", -40)]
                .map(|(ssid, signal)| Network {
                    ssid: ssid.into(),
                    signal,
                    secured: true,
                })
                .into())
        }
        fn join(&mut self, _: &str, password: &str) -> Result<(), String> {
            self.0 = password == "right password";
            self.0.then_some(()).ok_or_else(|| "Wrong password".into())
        }
        fn address(&mut self) -> Option<Ipv4Addr> {
            self.0.then_some(Ipv4Addr::LOCALHOST)
        }
    }

    #[derive(Clone, Default)]
    struct FakeStore(Arc<Mutex<Settings>>);

    impl Store for FakeStore {
        fn save(&mut self, settings: &Settings) -> Result<(), String> {
            *self.0.lock().unwrap() = settings.clone();
            Ok(())
        }
        fn restart(&mut self) {}
    }

    fn wait(shared: &Shared, check: impl Fn(&State) -> bool) -> State {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let state = shared.lock().clone();
            if check(&state) {
                return state;
            }
            assert!(Instant::now() < deadline, "timed out: {state:?}");
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn setup_from_scratch() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let printer = listener.local_addr().unwrap().to_string();
        crate::discover::tests::serve(
            listener,
            "200 OK",
            r#"{"result":{"moonraker_version":"v0.9"}}"#,
        );

        let shared = Shared::default();
        let store = FakeStore::default();
        let commands = start(
            Settings::default(),
            shared.clone(),
            Box::new(FakeWifi::default()),
            Box::new(store.clone()),
        )
        .unwrap();
        wait(&shared, |state| state.wifi == Wifi::Offline);

        commands.send(Command::ScanWifi).unwrap();
        let state = wait(&shared, |state| !state.setup.networks.is_empty());
        let names: Vec<_> = state
            .setup
            .networks
            .iter()
            .map(|network| network.ssid.as_str())
            .collect();
        assert_eq!(names, ["Home", "Far"]);

        let join = |password: &str| Command::Join {
            ssid: "Home".into(),
            password: password.into(),
        };
        commands.send(join("wrong password")).unwrap();
        wait(&shared, |state| {
            state.setup.task == Task::Failed("Wrong password".into())
        });
        assert!(store.0.lock().unwrap().ssid.is_empty());
        commands.send(join("right password")).unwrap();
        let state = wait(&shared, |state| state.setup.task == Task::Joined);
        assert!(matches!(state.wifi, Wifi::Connected { .. }));
        assert_eq!(store.0.lock().unwrap().ssid, "Home");

        // Choosing a printer interrupts the search.
        commands.send(Command::FindPrinters).unwrap();
        let choose = |host: &str, force| Command::UsePrinter {
            host: host.into(),
            force,
        };
        commands.send(choose("127.0.0.1:9", false)).unwrap();
        wait(&shared, |state| matches!(state.setup.task, Task::Failed(_)));
        assert!(store.0.lock().unwrap().host.is_empty());
        commands.send(choose(&printer, false)).unwrap();
        let state = wait(&shared, |state| state.setup.task == Task::Finished);
        assert_eq!(state.setup.search_progress, None);
        assert_eq!(store.0.lock().unwrap().host, printer);
        commands.send(choose("127.0.0.1:9", true)).unwrap();
        wait(&shared, |_| store.0.lock().unwrap().host == "127.0.0.1:9");

        commands
            .send(Command::SetDisplay {
                brightness: 40,
                sleep_minutes: 5,
            })
            .unwrap();
        wait(&shared, |_| store.0.lock().unwrap().brightness == 40);
        assert_eq!(store.0.lock().unwrap().ssid, "Home");
        commands.send(Command::Reset).unwrap();
        wait(&shared, |_| store.0.lock().unwrap().ssid.is_empty());
    }
}
