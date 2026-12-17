//! Renders the screens to PNG files, line by line like the firmware does.
//! Usage: cargo run -p moondash-sc01-app --example screenshots -- <folder> [printer-with-camera]

use moondash_sc01_app::{
    Dash, MainWindow,
    discover::Found,
    locale::{self, LANGUAGES, tr},
    printer::Printer,
    settings::Settings,
    state::{Link, Network, Setup, Shared, State, Task, Wifi},
    view,
};
use slint::{
    ComponentHandle, Model, PhysicalSize, PlatformError,
    platform::{
        Platform, WindowAdapter,
        software_renderer::{
            LineBufferProvider, MinimalSoftwareWindow, RepaintBufferType, Rgb565Pixel,
        },
    },
};
use std::{
    fs::File,
    ops::Range,
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};

const WIDTH: usize = 480;
const HEIGHT: usize = 320;
const STATUS: &str = r##"{
    "webhooks": {"state": "ready"},
    "print_stats": {"state": "printing", "print_duration": 4980,
        "filename": "Gehäuse_vorne_größer_0.2mm_PETG_with_a_rather_long_name_for_this_screen.gcode",
        "info": {"current_layer": 112, "total_layer": 260}},
    "virtual_sdcard": {"progress": 0.427},
    "extruder": {"temperature": 239.8, "target": 240, "pressure_advance": 0.042},
    "heater_bed": {"temperature": 79.9, "target": 80},
    "temperature_sensor chamber": {"temperature": 48.2},
    "fan": {"speed": 0.35},
    "fan_generic side_fan": {"speed": 0},
    "heater_fan hotend_fan": {"speed": 1},
    "toolhead": {"max_accel": 8000},
    "gcode_move": {"speed_factor": 1.0, "extrude_factor": 0.98},
    "AFC": {"units": ["Box_Turtle Turtle_1"], "lanes": ["lane1", "lane2", "lane3", "lane4"], "current_load": "lane1"},
    "AFC_BoxTurtle Turtle_1": {"lanes": ["lane1", "lane2", "lane3", "lane4"]},
    "AFC_stepper lane1": {"prep": true, "load": true, "material": "PETG", "color": "#1E88E5", "weight": 812, "map": "T0"},
    "AFC_stepper lane2": {"prep": true, "load": true, "material": "PETG", "color": "#FDD835", "weight": 455, "map": "T1"},
    "AFC_stepper lane3": {"prep": true, "load": true, "material": "ASA", "color": "#111111", "weight": 1000, "map": "T2"},
    "AFC_stepper lane4": {"prep": false, "load": false, "material": "", "color": "", "weight": 0, "map": "T3"}
}"##;

struct Screen(Rc<MinimalSoftwareWindow>);

impl Platform for Screen {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.0.clone())
    }
}

struct Frame(Vec<Rgb565Pixel>);

impl LineBufferProvider for &mut Frame {
    type TargetPixel = Rgb565Pixel;
    fn process_line(
        &mut self,
        line: usize,
        range: Range<usize>,
        render: impl FnOnce(&mut [Rgb565Pixel]),
    ) {
        render(&mut self.0[line * WIDTH..][range]);
    }
}

fn main() {
    let folder = PathBuf::from(std::env::args().nth(1).expect("output folder"));
    let screen = MinimalSoftwareWindow::new(RepaintBufferType::ReusedBuffer);
    slint::platform::set_platform(Box::new(Screen(screen.clone()))).unwrap();
    screen.set_size(PhysicalSize::new(WIDTH as u32, HEIGHT as u32));
    let mut frame = Frame(vec![Rgb565Pixel(0); WIDTH * HEIGHT]);

    let camera_host = std::env::args().nth(2);
    let mut printer = Printer::default();
    printer.set_objects(
        &[
            "AFC",
            "temperature_sensor chamber",
            "gcode_macro CLEAN_NOZZLE",
            "gcode_macro LIGHT",
            "gcode_macro LOAD_FILAMENT",
        ]
        .map(String::from),
    );
    printer.apply(&serde_json::from_str(STATUS).unwrap());
    let printing = State {
        wifi: Wifi::Connected {
            ssid: "Workshop".into(),
            address: [192, 168, 1, 77].into(),
        },
        link: Link::Connected,
        printer,
        host: camera_host.clone().unwrap_or("192.168.1.50".into()),
        notice: None,
        busy_lane: Some("lane3".into()),
        setup: Setup {
            networks: [
                ("Workshop", -48, true),
                ("Café Gäste", -63, false),
                ("FRITZ!Box 7590", -71, true),
                ("Far away", -85, true),
            ]
            .map(|(ssid, signal, secured)| Network {
                ssid: ssid.into(),
                signal,
                secured,
            })
            .into(),
            printers: [
                ("192.168.1.50", Some("voron"), true),
                ("192.168.1.62", None, false),
            ]
            .map(|(host, name, allowed)| Found {
                host: host.into(),
                name: name.map(Into::into),
                allowed,
            })
            .into(),
            ..Default::default()
        },
    };
    let with = |change: &dyn Fn(&mut State)| {
        let mut state = printing.clone();
        change(&mut state);
        state
    };
    let new = with(&|state| state.wifi = Wifi::Offline);
    let searching = with(&|state| state.setup.search_progress = Some(0.42));
    let joining =
        with(&|state| state.setup.task = Task::Running("Connecting to FRITZ!Box 7590".into()));
    let refused = with(&|state| state.setup.task = Task::Failed(tr("refused").into()));
    let idle = with(&|state| {
        state.printer.print_state = "standby".into();
        state.busy_lane = None;
    });
    let plain = with(&|state| {
        state.printer.print_state = "standby".into();
        state.printer.afc = None;
        state.printer.chamber_object = None;
    });
    let stopped = with(&|state| {
        state.printer.klippy = "shutdown".into();
        state.printer.message = "MCU 'mcu' shutdown: Timer too close".into();
    });
    let notice = with(&|state| state.notice = Some("Must home axis first".into()));
    let screens = [
        ("home-printing", &printing, "home", 0, ""),
        ("home-idle", &idle, "home", 0, ""),
        ("home-plain", &plain, "home", 0, ""),
        ("home-stopped", &stopped, "home", 0, ""),
        ("home-notice", &notice, "home", 0, ""),
        ("home-cancel", &printing, "home", 0, "cancel"),
        ("home-nozzle", &printing, "home", 0, "nozzle"),
        ("home-speed", &printing, "home", 0, "speed"),
        ("shortcuts", &printing, "shortcuts", 0, ""),
        ("setup-done", &printing, "home", 4, ""),
        ("filament", &printing, "filament", 0, ""),
        ("filament-lane", &idle, "filament", 0, "lane"),
        ("tune", &printing, "tune", 0, ""),
        ("tune-advance", &printing, "tune", 0, "tune"),
        ("settings", &printing, "settings", 0, ""),
        ("settings-reset", &printing, "settings", 0, "reset"),
        ("setup-language", &new, "home", 1, ""),
        ("setup-wifi", &new, "home", 2, ""),
        ("setup-password", &new, "home", 2, "password"),
        ("setup-joining", &joining, "home", 2, ""),
        ("setup-printer", &searching, "home", 3, ""),
        ("setup-address", &printing, "home", 3, "host"),
        ("setup-refused", &refused, "home", 3, ""),
        ("change-wifi", &printing, "settings", -2, ""),
    ];
    for (language, (name, state, page, step, detail)) in LANGUAGES
        .iter()
        .flat_map(|(code, _)| screens.iter().map(move |screen| (code, *screen)))
    {
        let settings = Settings {
            language: (*language).into(),
            ssid: "Workshop".into(),
            password: "a password".into(),
            host: "192.168.1.50".into(),
            shortcuts: if name == "home-plain" {
                Vec::new()
            } else {
                vec!["LIGHT".into(), "CLEAN_NOZZLE".into()]
            },
            ..Default::default()
        };
        locale::select(language);
        let shared = Shared::default();
        *shared.lock() = state.clone();
        if name == "setup-refused" {
            shared.lock().setup.task = Task::Failed(tr("refused").into());
        }
        let (commands, _receiver) = std::sync::mpsc::channel();
        let window = MainWindow::new().unwrap();
        window.show().unwrap();
        let _timer = view::attach(&window, &settings, shared, commands);
        window.set_page(page.into());
        if step != 0 {
            window.set_guided(step > 0);
            window.invoke_open_setup(i32::abs(step));
            window.set_editing(detail.into());
        }
        let dash = window.global::<Dash>();
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            std::thread::sleep(Duration::from_millis(60));
            slint::platform::update_timers_and_animations();
            let waiting = page == "home"
                && step == 0
                && camera_host.is_some()
                && dash.get_camera_picture().size().width == 0;
            if !waiting || Instant::now() > deadline {
                break;
            }
        }
        if step == 0 {
            if detail == "tune" {
                window.set_tuning(dash.get_tune().row_data(4).unwrap());
            }
            if detail == "lane" {
                window.set_lane(dash.get_lanes().row_data(1).unwrap());
            }
            window.set_dialog(detail.into());
        }
        window.window().request_redraw();
        assert!(screen.draw_if_needed(|renderer| {
            renderer.render_by_line(&mut frame);
        }));
        let rgb: Vec<u8> = frame
            .0
            .iter()
            .flat_map(|pixel| {
                let value = pixel.0;
                [
                    (value >> 8) as u8 & 0xf8,
                    (value >> 3) as u8 & 0xfc,
                    (value << 3) as u8,
                ]
            })
            .collect();
        let file = File::create(folder.join(format!("{language}-{name}.png"))).unwrap();
        let mut encoder = png::Encoder::new(file, WIDTH as u32, HEIGHT as u32);
        encoder.set_color(png::ColorType::Rgb);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&rgb)
            .unwrap();
        window.hide().unwrap();
    }
}
