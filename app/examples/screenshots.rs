//! Renders the screens to PNG files, line by line like the firmware does.
//! Usage: cargo run -p moondash-esp-app --example screenshots -- <folder> [printer-with-camera [print-file]]

use moondash_esp_app::{
    Dash, DeviceInfo, MainWindow,
    discover::Found,
    locale::{self, LANGUAGES, tr},
    printer::Printer,
    settings::{Rotation, Settings, Shortcut},
    simulation::Scenario,
    state::{Link, Network, Setup, Shared, State, Task, Wifi},
    update::Release,
    view,
};
use slint::{
    ComponentHandle, LogicalPosition, Model, PhysicalSize, PlatformError,
    platform::{
        Platform, PointerEventButton, WindowAdapter, WindowEvent,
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

const PANEL: (u32, u32) = (320, 480);
const STATUS: &str = r##"{
    "webhooks": {"state": "ready"},
    "print_stats": {"state": "printing", "print_duration": 4980,
        "filename": "Gehäuse_vorne_größer_0.2mm_PETG_with_a_rather_long_name_for_this_screen.gcode",
        "info": {"current_layer": 112, "total_layer": 260}},
    "virtual_sdcard": {"progress": 0.427},
    "extruder": {"temperature": 239.8, "target": 240, "pressure_advance": 0.042},
    "output_pin light": {"value": 1},
    "heater_bed": {"temperature": 79.9, "target": 80},
    "temperature_sensor chamber": {"temperature": 48.2},
    "fan": {"speed": 0.35},
    "fan_generic side_fan": {"speed": 0},
    "heater_fan hotend_fan": {"speed": 1},
    "toolhead": {"max_accel": 8000, "homed_axes": "xyz"},
    "gcode_move": {"speed_factor": 1.0, "extrude_factor": 0.98},
    "AFC": {"units": ["Box_Turtle Turtle_1", "Box_Turtle Turtle_2"], "lanes": ["lane1", "lane2", "lane3", "lane4"], "current_load": "lane1"},
    "AFC_BoxTurtle Turtle_1": {"lanes": ["lane1", "lane2", "lane3", "lane4"]},
    "AFC_BoxTurtle Turtle_2": {"lanes": ["lane5"]},
    "AFC_stepper lane1": {"prep": true, "load": true, "material": "PETG", "color": "#1E88E5", "weight": 812, "map": "T0", "runout_lane": "lane2"},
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

struct Frame {
    pixels: Vec<Rgb565Pixel>,
    width: usize,
}

impl LineBufferProvider for &mut Frame {
    type TargetPixel = Rgb565Pixel;
    fn process_line(
        &mut self,
        line: usize,
        range: Range<usize>,
        render: impl FnOnce(&mut [Rgb565Pixel]),
    ) {
        render(&mut self.pixels[line * self.width..][range]);
    }
}

fn main() {
    let folder = PathBuf::from(std::env::args().nth(1).expect("output folder"));
    let screen = MinimalSoftwareWindow::new(RepaintBufferType::ReusedBuffer);
    slint::platform::set_platform(Box::new(Screen(screen.clone()))).unwrap();
    let mut frame = Frame {
        pixels: vec![Rgb565Pixel(0); (PANEL.0 * PANEL.1) as usize],
        width: 0,
    };

    let camera_host = std::env::args().nth(2);
    let mut printer = Printer::default();
    printer.set_objects(
        &[
            "AFC",
            "temperature_sensor chamber",
            "gcode_macro CLEAN_NOZZLE",
            "gcode_macro LIGHT",
            "gcode_macro LOAD_FILAMENT",
            "output_pin light",
            "toolhead",
            // Z tilt and quad gantry leveling exclude each other.
            "quad_gantry_level",
            "bed_mesh",
            "screws_tilt_adjust",
        ]
        .map(String::from),
    );
    printer.apply(&serde_json::from_str(STATUS).unwrap());
    let print_file = std::env::args().nth(3);
    if let Some(file) = &print_file {
        printer.filename.clone_from(file);
    }
    let printing = State {
        wifi: Wifi::Connected {
            ssid: "Workshop".into(),
            address: [192, 168, 1, 77].into(),
        },
        link: Link::Connected,
        printer,
        host: camera_host.clone().unwrap_or("192.168.1.50".into()),
        printers: vec![
            camera_host.clone().unwrap_or("192.168.1.50".into()),
            "voron.local".into(),
            "192.168.1.61:7125".into(),
            "trident.local".into(),
            "ender.lan:7125".into(),
        ],
        shortcuts: Vec::new(),
        names: Default::default(),
        printer_names: [
            ("voron.local", "Voron 2.4"),
            ("192.168.1.61:7125", "Ender 3"),
        ]
        .map(|(host, name)| (host.into(), name.into()))
        .into(),
        notice: None,
        busy_lanes: vec![("lane3".into(), "load")],
        save: Default::default(),
        simulation: Default::default(),
        update: Default::default(),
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
    let simulated = with(&|state| {
        state.printer.print_state = "standby".into();
        state.busy_lanes.clear();
        state.toggle_simulation(Scenario::Print);
        state.toggle_simulation(Scenario::Afc);
    });
    let release = Release {
        version: "0.2.0".into(),
        url: String::new(),
        size: 1,
    };
    let updatable = with(&|state| {
        state.printer.print_state = "standby".into();
        state.update.checked = true;
        state.update.available = Some(release.clone());
    });
    let updating = with(&|state| {
        state.update.available = Some(release.clone());
        state.update.progress = Some(0.42);
    });
    let idle = with(&|state| {
        state.printer.print_state = "standby".into();
        state.busy_lanes.clear();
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
        ("shortcuts-empty", &printing, "shortcuts", 0, ""),
        ("shortcuts-edit", &printing, "shortcuts", 0, "shortcut"),
        ("shortcuts-macro", &printing, "shortcuts", 0, "shortcut"),
        ("shortcuts-filter", &printing, "shortcuts", 0, "shortcut"),
        ("shortcuts-icon", &printing, "shortcuts", 0, "shortcut"),
        ("setup-done", &printing, "home", 4, ""),
        ("filament", &printing, "filament", 0, ""),
        ("filament-idle", &idle, "filament", 0, ""),
        ("filament-lane", &idle, "filament", 0, "lane"),
        ("filament-material", &idle, "filament", 0, "lane"),
        ("filament-color", &idle, "filament", 0, "lane"),
        ("filament-spool", &idle, "filament", 0, "spool"),
        ("tune", &printing, "tune", 0, ""),
        ("motion", &idle, "motion", 0, ""),
        ("dev", &simulated, "dev", 0, ""),
        ("files", &idle, "files", 0, ""),
        ("files-print", &idle, "files", 0, "file"),
        ("files-lane", &idle, "files", 0, "tool-lane"),
        ("files-mapped", &simulated, "files", 0, "file"),
        ("home-simulated", &simulated, "home", 0, ""),
        ("home-usage", &printing, "home", 0, ""),
        ("home-light", &printing, "home", 0, ""),
        ("filament-light", &printing, "filament", 0, ""),
        ("motion-light", &idle, "motion", 0, ""),
        (
            "settings-appearance",
            &printing,
            "settings",
            0,
            "appearance",
        ),
        ("settings-printers", &printing, "settings", 0, "printers"),
        ("tune-advance", &printing, "tune", 0, "tune"),
        ("settings", &printing, "settings", 0, ""),
        ("settings-update", &updatable, "settings", 0, ""),
        ("update-question", &updatable, "settings", 0, "update"),
        ("update-installing", &updating, "home", 0, ""),
        (
            "settings-orientation",
            &printing,
            "settings",
            0,
            "orientation",
        ),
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
    let turns = [0, 90].map(Rotation::from_degrees);
    for ((language, rotation), (name, state, page, step, detail)) in LANGUAGES
        .iter()
        .flat_map(|(code, _)| turns.map(|rotation| (code, rotation)))
        .flat_map(|turn| screens.iter().map(move |screen| (turn, *screen)))
    {
        let (width, height) = rotation.size(PANEL);
        let portrait = height > width;
        frame.width = width as usize;
        screen.set_size(PhysicalSize::new(width, height));
        let settings = Settings {
            language: (*language).into(),
            ssid: "Workshop".into(),
            password: "a password".into(),
            host: "192.168.1.50".into(),
            rotation,
            light: name.ends_with("-light") || name == "settings-appearance",
            accent: if name == "settings-appearance" {
                0xff9800
            } else {
                0x2196f3
            },
            shortcuts: if name == "home-plain" || name == "shortcuts-empty" {
                Vec::new()
            } else {
                vec![Shortcut {
                    name: "Light".into(),
                    icon: "mdi-lightbulb".into(),
                    inactive: "LIGHT".into(),
                    sensor: "output_pin light".into(),
                    ..Default::default()
                }]
            },
            ..Default::default()
        };
        locale::select(language);
        let shared = Shared::default();
        *shared.lock() = state.clone();
        // As the controller does: the shortcuts of the printer in use.
        shared.lock().shortcuts = settings.shortcuts.clone();
        if name == "setup-refused" {
            shared.lock().setup.task = Task::Failed(tr("refused").into());
        }
        let (commands, _receiver) = std::sync::mpsc::channel();
        let window = MainWindow::new().unwrap();
        window.show().unwrap();
        let _timer = view::attach(
            &window,
            &settings,
            moondash_esp_app::settings::CameraRates { default: 1, max: 2 },
            shared,
            commands,
        );
        window.set_page(page.into());
        if step != 0 {
            window.set_guided(step > 0);
            window.invoke_open_setup(i32::abs(step));
            window.set_editing(detail.into());
        }
        let dash = window.global::<Dash>();
        dash.set_usage_on_camera(name == "home-usage");
        if name == "home-usage" {
            dash.set_camera_rate("1.9 fps".into());
        }
        if page == "dev" || name == "home-usage" {
            dash.set_device(DeviceInfo {
                shown: true,
                ram_used: 214,
                ram_total: 349,
                ram_lowest: 118,
                ram_largest: 88,
                psram_used: 188,
                psram_total: 2048,
                stack_free: 12,
                cpu: slint::ModelRc::new(slint::VecModel::from(vec![34, 8])),
                uptime: "1 h 07 min".into(),
                board: "WT32-SC01 Plus".into(),
                started: "PowerOn".into(),
                crash: "abort() was called at PC 0x4037ca6f on core 0 in wifi".into(),
            });
        }
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            std::thread::sleep(Duration::from_millis(60));
            slint::platform::update_timers_and_animations();
            if page == "files" {
                // The page asks for its files once it's drawn.
                window.window().request_redraw();
                screen.draw_if_needed(|renderer| {
                    renderer.render_by_line(&mut frame);
                });
            }
            // Files and their pictures come from the printer, if there is one.
            let files_waiting = page == "files"
                && camera_host.is_some()
                && (dash.get_files_status() != ""
                    || dash
                        .get_files()
                        .iter()
                        .take(4)
                        .any(|row| !row.folder && row.picture.size().width == 0));
            if files_waiting && Instant::now() < deadline {
                continue;
            }
            let waiting = page == "home"
                && step == 0
                && camera_host.is_some()
                && (dash.get_camera_picture().size().width == 0
                    || (print_file.is_some()
                        && dash.get_print_active()
                        && dash.get_thumbnail().size().width == 0));
            if !waiting || Instant::now() > deadline {
                break;
            }
        }
        if step == 0 {
            if detail == "tune" {
                window.set_tuning(dash.get_tune().row_data(2).unwrap());
            }
            match detail {
                "lane" => window.invoke_open_lane("lane2".into()),
                "spool" => window.invoke_open_runout("lane1".into()),
                "shortcut" => dash.invoke_open_shortcut(0),
                "file" | "tool-lane" => {
                    let first = dash.get_files().iter().position(|row| !row.folder);
                    dash.invoke_choose_file(first.unwrap_or_default() as i32);
                    if let Some(tool) = dash.get_file_tools().row_data(0)
                        && detail == "tool-lane"
                    {
                        dash.set_map_unit(tool.unit);
                        dash.set_map_tool(tool);
                    }
                }
                _ => {}
            }
            window.set_dialog(detail.into());
        }
        let taps: &[(f32, f32)] = match (name, portrait) {
            ("shortcuts-macro", false) => &[(100.0, 120.0)],
            ("shortcuts-macro", true) => &[(80.0, 200.0)],
            ("shortcuts-icon", false) => &[(420.0, 70.0)],
            ("shortcuts-icon", true) => &[(260.0, 150.0)],
            ("filament-material", false) => &[(300.0, 90.0)],
            ("filament-material", true) => &[(150.0, 265.0)],
            ("filament-color", false) => &[(300.0, 155.0)],
            ("filament-color", true) => &[(150.0, 335.0)],
            ("shortcuts-filter", false) => &[(100.0, 120.0), (200.0, 66.0)],
            ("shortcuts-filter", true) => &[(80.0, 200.0), (150.0, 80.0)],
            // Picks lane3 for the first tool.
            ("files-mapped", false) => &[(90.0, 200.0), (235.0, 150.0)],
            ("files-mapped", true) => &[(60.0, 290.0), (195.0, 250.0)],
            _ => &[],
        };
        for (x, y) in taps.iter().copied() {
            let position = LogicalPosition::new(x, y);
            let button = PointerEventButton::Left;
            // Layouts are only calculated when drawing.
            window.window().request_redraw();
            screen.draw_if_needed(|renderer| {
                renderer.render_by_line(&mut frame);
            });
            for event in [
                WindowEvent::PointerPressed { position, button },
                WindowEvent::PointerReleased { position, button },
            ] {
                screen.dispatch_event(event);
                // A flickable waits a moment before it passes on a touch.
                std::thread::sleep(Duration::from_millis(150));
                slint::platform::update_timers_and_animations();
            }
        }
        window.window().request_redraw();
        assert!(screen.draw_if_needed(|renderer| {
            renderer.render_by_line(&mut frame);
        }));
        let rgb: Vec<u8> = frame
            .pixels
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
        let file = File::create(folder.join(format!(
            "{language}-{}{name}.png",
            if portrait { "vertical-" } else { "" }
        )))
        .unwrap();
        let mut encoder = png::Encoder::new(file, width, height);
        encoder.set_color(png::ColorType::Rgb);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&rgb)
            .unwrap();
        window.hide().unwrap();
    }
}
