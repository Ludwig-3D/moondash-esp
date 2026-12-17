use crate::{
    Dash, I18n, Icons, LaneRow, LanguageRow, MacroRow, MainWindow, NetworkRow, PrinterRow, TuneRow,
    UnitRow,
    camera::Feed,
    controller::Command,
    locale::{self, LANGUAGES, tr, tr_with},
    printer::{Afc, Heater, Lane, Printer},
    settings::{MAX_SHORTCUTS, MIN_BRIGHTNESS, Settings},
    state::{Link, Request, Setup, Shared, State, Task, Wifi},
};
use slint::{
    Color, ComponentHandle, Image, Model, ModelRc, SharedString, Timer, TimerMode, VecModel,
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::mpsc::Sender,
    time::Duration,
};

const LANGUAGE_STEP: i32 = 1;
const WIFI_STEP: i32 = 2;
const PRINTER_STEP: i32 = 3;
const LAST_STEP: i32 = 4;
/// How often the display looks for news.
const INTERVAL: Duration = Duration::from_millis(50);
const CAMERA_SPACE: (u32, u32) = (334, 200);
/// The shortest time between pictures. More would keep the device too busy for touch.
const CAMERA_INTERVAL: Duration = Duration::from_millis(250);
/// A lane without filament, as in Moondash.
const EMPTY_COLOR: u32 = 0x434343;

/// Connects the window to the shared state and the controller. The returned timer
/// keeps the display current while it is alive.
pub fn attach(
    window: &MainWindow,
    settings: &Settings,
    shared: Shared,
    commands: Sender<Command>,
) -> Timer {
    locale::select(&settings.language);
    let send = move |command| {
        if commands.send(command).is_err() {
            log::error!("the controller has stopped");
        }
    };
    let language_changed = Rc::new(Cell::new(false));
    attach_setup(window, settings, &shared, send.clone(), &language_changed);
    let camera_index = Rc::new(Cell::new(0));
    attach_pages(window, settings, &shared, send, &camera_index);

    let mut shown = State::default();
    show(window, &shown);
    show_setup(window, &shown);
    let mut camera = Camera {
        feed: None,
        index: camera_index,
    };
    let weak = window.as_weak();
    let timer = Timer::default();
    timer.start(TimerMode::Repeated, INTERVAL, move || {
        let Some(window) = weak.upgrade() else { return };
        let relabel = language_changed.take();
        let state = {
            let mut state = shared.lock();
            if *state == shown && !relabel {
                None
            } else {
                let current = state.clone();
                // These only announce a step once.
                if matches!(state.setup.task, Task::Joined | Task::Finished) {
                    state.setup.task = Task::None;
                }
                Some(current)
            }
        };
        if let Some(state) = state {
            show(&window, &state);
            if state.setup != shown.setup || state.wifi != shown.wifi || relabel {
                show_setup(&window, &state);
            }
            match state.setup.task {
                Task::Joined if window.get_guided() => window.invoke_open_setup(PRINTER_STEP),
                Task::Finished if window.get_guided() => window.invoke_open_setup(LAST_STEP),
                Task::Joined | Task::Finished => window.invoke_close_setup(),
                _ => {}
            }
            shown = state;
        }
        camera.update(&window, &shown.host);
    });
    timer
}

fn attach_setup(
    window: &MainWindow,
    settings: &Settings,
    shared: &Shared,
    send: impl Fn(Command) + Clone + 'static,
    language_changed: &Rc<Cell<bool>>,
) {
    let texts = window.global::<I18n>();
    texts.on_lookup(|key, language| locale::text(&key, &language).into());
    window.set_languages(ModelRc::new(VecModel::from_iter(LANGUAGES.map(
        |(code, name)| LanguageRow {
            code: code.into(),
            name: name.into(),
        },
    ))));
    show_language(window, &settings.language);
    window.on_set_language({
        let send = send.clone();
        let changed = language_changed.clone();
        let weak = window.as_weak();
        move |code| {
            locale::select(&code);
            if let Some(window) = weak.upgrade() {
                show_language(&window, &code);
            }
            changed.set(true);
            send(Command::SetLanguage(code.into()));
        }
    });
    window.set_host(settings.host.as_str().into());
    window.on_without_last(|text| {
        let mut text = text.to_string();
        text.pop();
        text.into()
    });
    window.on_scan_wifi({
        let send = send.clone();
        move || send(Command::ScanWifi)
    });
    window.on_join({
        let send = send.clone();
        move |ssid, password| {
            send(Command::Join {
                ssid: ssid.into(),
                password: password.into(),
            })
        }
    });
    window.on_find_printers({
        let send = send.clone();
        move || send(Command::FindPrinters)
    });
    window.on_use_printer({
        let send = send.clone();
        move |host, force| {
            send(Command::UsePrinter {
                host: host.into(),
                force,
            })
        }
    });
    window.on_dismiss_task({
        let shared = shared.clone();
        move || shared.lock().setup.task = Task::None
    });
    window.on_setup_closed(move || send(Command::SetupClosed));

    if !settings.is_complete() {
        window.set_guided(true);
        window.invoke_open_setup(if settings.language.is_empty() {
            LANGUAGE_STEP
        } else if settings.validate_wifi().is_err() {
            WIFI_STEP
        } else {
            PRINTER_STEP
        });
    }
}

fn show_language(window: &MainWindow, code: &str) {
    let (code, name) = LANGUAGES
        .into_iter()
        .find(|(known, _)| *known == code)
        .unwrap_or(LANGUAGES[0]);
    window.global::<I18n>().set_language(code.into());
    window.set_language_name(name.into());
}

fn attach_pages(
    window: &MainWindow,
    settings: &Settings,
    shared: &Shared,
    send: impl Fn(Command) + Clone + 'static,
    camera_index: &Rc<Cell<usize>>,
) {
    let dash = window.global::<Dash>();
    dash.set_version(env!("CARGO_PKG_VERSION").into());
    dash.set_brightness(settings.brightness.clamp(MIN_BRIGHTNESS, 100).into());
    dash.set_sleep_minutes(settings.sleep_minutes.into());
    dash.on_set_display({
        let send = send.clone();
        let weak = window.as_weak();
        move |brightness, sleep_minutes| {
            let Some(window) = weak.upgrade() else { return };
            let dash = window.global::<Dash>();
            dash.set_brightness(brightness);
            dash.set_sleep_minutes(sleep_minutes);
            send(Command::SetDisplay {
                brightness: brightness.clamp(MIN_BRIGHTNESS.into(), 100) as u8,
                sleep_minutes: sleep_minutes.clamp(0, 255) as u8,
            });
        }
    });
    let shortcuts = Rc::new(RefCell::new(settings.shortcuts.clone()));
    show_shortcuts(window, &shortcuts.borrow());
    dash.on_toggle_shortcut({
        let send = send.clone();
        let weak = window.as_weak();
        move |name| {
            let Some(window) = weak.upgrade() else { return };
            let mut shortcuts = shortcuts.borrow_mut();
            match shortcuts.iter().position(|shortcut| *shortcut == *name) {
                Some(index) => drop(shortcuts.remove(index)),
                None if shortcuts.len() < MAX_SHORTCUTS => shortcuts.push(name.into()),
                None => return,
            }
            show_shortcuts(&window, &shortcuts);
            send(Command::SetShortcuts(shortcuts.clone()));
        }
    });
    dash.on_restart({
        let send = send.clone();
        move || send(Command::Restart)
    });
    dash.on_reset(move || send(Command::Reset));
    dash.on_dismiss_notice({
        let shared = shared.clone();
        move || shared.lock().notice = None
    });
    dash.on_next_camera({
        let index = camera_index.clone();
        move || index.set(index.get() + 1)
    });

    let request = {
        let shared = shared.clone();
        move |request| shared.request(request)
    };
    dash.on_pause({
        let request = request.clone();
        move || request(Request::Pause)
    });
    dash.on_resume({
        let request = request.clone();
        move || request(Request::Resume)
    });
    dash.on_cancel_print({
        let request = request.clone();
        move || request(Request::Cancel)
    });
    dash.on_restart_firmware({
        let request = request.clone();
        move || request(Request::RestartFirmware)
    });
    dash.on_heat({
        let request = request.clone();
        move |heater, target| {
            request(Request::Heat {
                heater: if heater == "extruder" {
                    "extruder"
                } else {
                    "heater_bed"
                },
                target: target.max(0) as u32,
            })
        }
    });
    dash.on_set_speed({
        let request = request.clone();
        move |percent| request(Request::Speed(percent.clamp(1, 1000) as u32))
    });
    dash.on_run_macro({
        let request = request.clone();
        move |name| request(Request::Macro(name.into()))
    });
    dash.on_set_tune({
        let request = request.clone();
        move |key, value| {
            let value = value.max(0) as u32;
            request(match key.as_str() {
                "speed" => Request::Speed(value),
                "flow" => Request::Flow(value),
                "pressure_advance" => Request::PressureAdvance(value),
                "acceleration" => Request::Acceleration(value),
                fan => Request::Fan(fan.into(), value.min(100)),
            })
        }
    });
    dash.on_load_lane({
        let request = request.clone();
        move |lane| request(Request::LoadLane(lane.into()))
    });
    dash.on_unload_lane({
        let request = request.clone();
        move |lane| request(Request::UnloadLane(lane.into()))
    });
    dash.on_eject_lane(move |lane| request(Request::EjectLane(lane.into())));
}

fn show_shortcuts(window: &MainWindow, shortcuts: &[String]) {
    let dash = window.global::<Dash>();
    dash.set_shortcuts(ModelRc::new(VecModel::from_iter(
        shortcuts.iter().map(SharedString::from),
    )));
    let macros: Vec<SharedString> = dash.get_macros().iter().map(|row| row.name).collect();
    show_macros(&dash, macros);
}

fn show_macros(dash: &Dash, names: Vec<SharedString>) {
    let shortcuts: Vec<SharedString> = dash.get_shortcuts().iter().collect();
    let rows: Vec<MacroRow> = names
        .into_iter()
        .map(|name| MacroRow {
            chosen: shortcuts.contains(&name),
            name,
        })
        .collect();
    if !dash.get_macros().iter().eq(rows.iter().cloned()) {
        dash.set_macros(ModelRc::new(VecModel::from(rows)));
    }
}

/// Runs the camera only while it is visible.
struct Camera {
    feed: Option<(Feed, usize)>,
    index: Rc<Cell<usize>>,
}

impl Camera {
    fn update(&mut self, window: &MainWindow, host: &str) {
        let dash = window.global::<Dash>();
        let wanted = window.get_camera_shown();
        // Without a printer there's nothing to ask.
        let wanted = wanted && !host.is_empty() && dash.get_online();
        let index = self.index.get();
        if self
            .feed
            .as_ref()
            .is_some_and(|(_, running)| !wanted || *running != index)
        {
            self.feed = None;
            dash.set_camera_picture(Image::default());
            dash.set_camera_rate(SharedString::default());
            dash.set_camera_problem(SharedString::default());
        }
        if !wanted {
            return;
        }
        let Some((feed, _)) = &self.feed else {
            match Feed::start(host, index, CAMERA_SPACE, CAMERA_INTERVAL) {
                Ok(feed) => self.feed = Some((feed, index)),
                Err(error) => {
                    if dash.get_camera_problem() != *error {
                        log::error!("camera: {error}");
                    }
                    dash.set_camera_problem(error.into());
                }
            }
            return;
        };
        let mut output = feed.output();
        dash.set_camera_problem(output.problem.as_deref().unwrap_or_default().into());
        dash.set_camera_name(output.name.as_str().into());
        dash.set_camera_count(output.count as i32);
        if output.per_second > 0.0 {
            dash.set_camera_rate(slint::format!("{:.1} fps", output.per_second));
        }
        if let Some(picture) = output.picture.take() {
            dash.set_camera_picture(Image::from_rgb8(picture));
        }
    }
}

fn show_setup(window: &MainWindow, state: &State) {
    let Setup {
        networks,
        scanning,
        scan_error,
        printers,
        search_progress,
        task,
    } = &state.setup;
    let (current, address) = match &state.wifi {
        Wifi::Connected { ssid, address } => (ssid.as_str(), address.to_string()),
        _ => ("", String::new()),
    };
    window.set_wifi_name(current.into());
    window.set_address(address.into());
    window.set_scanning(*scanning);
    window.set_scan_error(scan_error.as_deref().unwrap_or_default().into());
    window.set_networks(ModelRc::new(VecModel::from_iter(networks.iter().map(
        |network| NetworkRow {
            ssid: network.ssid.as_str().into(),
            strength: strength(network.signal),
            secured: network.secured,
            current: network.ssid == current,
        },
    ))));
    window.set_searching(search_progress.is_some());
    window.set_search_progress(search_progress.unwrap_or_default());
    window.set_printers(ModelRc::new(VecModel::from_iter(printers.iter().map(
        |printer| PrinterRow {
            name: printer.name.as_deref().unwrap_or("Moonraker").into(),
            detail: if printer.allowed {
                printer.host.as_str().into()
            } else {
                slint::format!("{} – {}", printer.host, tr("refused_short"))
            },
            host: printer.host.as_str().into(),
        },
    ))));
    let (title, error) = match task {
        Task::Running(title) => (title.as_str(), ""),
        Task::Failed(error) => ("", error.as_str()),
        _ => ("", ""),
    };
    window.set_task_title(title.into());
    window.set_task_error(error.into());
}

/// From 1 to 4 bars.
fn strength(signal: i8) -> i32 {
    match signal {
        -55.. => 4,
        -67.. => 3,
        -77.. => 2,
        _ => 1,
    }
}

fn show(window: &MainWindow, state: &State) {
    let (title, detail, problem) = headline(state);
    let printer = &state.printer;
    let dash = window.global::<Dash>();
    let online = state.link == Link::Connected && matches!(state.wifi, Wifi::Connected { .. });
    window.set_printer_host(state.host.as_str().into());
    dash.set_title(title.into());
    dash.set_detail(detail.into());
    dash.set_problem(problem);
    dash.set_online(online);
    dash.set_can_restart_firmware(
        online && matches!(printer.klippy.as_str(), "shutdown" | "error"),
    );
    dash.set_print_active(
        printer.klippy == "ready" && matches!(printer.print_state.as_str(), "printing" | "paused"),
    );
    dash.set_printing(printer.is_printing());
    dash.set_progress(printer.progress.clamp(0.0, 1.0));
    dash.set_progress_text(slint::format!("{}%", percent(printer.progress)));
    dash.set_elapsed(duration(printer.print_duration));
    dash.set_remaining(remaining(printer));
    dash.set_layer(match (printer.layer, printer.layers) {
        (Some(layer), Some(layers)) => slint::format!("{layer}/{layers}"),
        (Some(layer), None) => slint::format!("{layer}"),
        _ => SharedString::default(),
    });
    set_heater(
        &printer.nozzle,
        |value| dash.set_nozzle(value),
        |value| dash.set_nozzle_target(value),
    );
    dash.set_nozzle_set(printer.nozzle.target as i32);
    set_heater(
        &printer.bed,
        |value| dash.set_bed(value),
        |value| dash.set_bed_target(value),
    );
    dash.set_bed_set(printer.bed.target as i32);
    dash.set_has_chamber(printer.chamber_object.is_some());
    set_heater(&printer.chamber, |value| dash.set_chamber(value), |_| {});
    let share = |value: f32| slint::format!("{:.0}%", value * 100.0);
    dash.set_fan(share(printer.fan));
    dash.set_speed(share(printer.speed));
    dash.set_speed_set((printer.speed * 100.0).round() as i32);
    dash.set_ready(online && printer.klippy == "ready");
    dash.set_shortcuts_hint(tr_with("shortcuts_detail", MAX_SHORTCUTS).into());
    show_macros(
        &dash,
        printer.macros.iter().map(SharedString::from).collect(),
    );
    dash.set_flow(share(printer.flow));
    dash.set_notice(state.notice.as_deref().unwrap_or_default().into());
    dash.set_has_afc(printer.afc.is_some());
    dash.set_lane_busy(state.busy_lane.is_some());
    show_lanes(&dash, state);
    show_tune(
        window,
        if online {
            tune_values(printer)
        } else {
            Vec::new()
        },
    );
}

/// A value on the Tune page.
#[derive(Debug, PartialEq)]
struct Tune {
    key: String,
    name: String,
    value: String,
    icon: TuneIcon,
    active: bool,
    adjustable: bool,
    current: i32,
    range: (i32, i32),
    steps: (i32, i32),
    scale: i32,
    unit: &'static str,
    presets: [i32; 5],
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum TuneIcon {
    Fan,
    Speed,
    Flow,
}

fn tune_values(printer: &Printer) -> Vec<Tune> {
    let percent = |value: f32| (value * 100.0).round() as i32;
    let factor = |key: &str, icon, value: f32| Tune {
        key: key.into(),
        name: String::new(),
        value: format!("{}%", percent(value)),
        icon,
        active: percent(value) != 100,
        adjustable: true,
        current: percent(value),
        range: (10, 300),
        steps: (1, 10),
        scale: 1,
        unit: "%",
        presets: [50, 75, 100, 125, 150],
    };
    let fan = |object: &str, speed: f32| Tune {
        name: match object.split_once(' ') {
            Some((_, name)) => name.replace('_', " "),
            None => tr("part_fan").into(),
        },
        active: speed > 0.0,
        // Klipper itself decides about the others.
        adjustable: object == "fan" || object.starts_with("fan_generic "),
        range: (0, 100),
        presets: [0, 25, 50, 75, 100],
        ..factor(object, TuneIcon::Fan, speed)
    };
    let mut values = Vec::new();
    values.extend(
        printer
            .fans
            .iter()
            .map(|(object, speed)| fan(object, *speed)),
    );
    // Those that can be changed come first.
    values.sort_by_key(|value| !value.adjustable);
    let readonly = values.partition_point(|value| value.adjustable);
    let mut more = vec![
        Tune {
            name: tr("flow").into(),
            ..factor("flow", TuneIcon::Flow, printer.flow)
        },
        Tune {
            name: tr("speed").into(),
            ..factor("speed", TuneIcon::Speed, printer.speed)
        },
    ];
    if let Some(advance) = printer.pressure_advance {
        more.push(Tune {
            name: tr("pressure_advance").into(),
            value: format!("{advance:.3}"),
            active: false,
            current: (advance * 1000.0).round() as i32,
            range: (0, 1000),
            steps: (1, 10),
            scale: 1000,
            unit: "",
            presets: [0, 20, 40, 60, 80],
            ..factor("pressure_advance", TuneIcon::Flow, 1.0)
        });
    }
    if let Some(acceleration) = printer.acceleration {
        more.push(Tune {
            name: tr("acceleration").into(),
            value: format!("{acceleration:.0} mm/s²"),
            active: false,
            current: acceleration as i32,
            range: (100, 50_000),
            steps: (100, 1000),
            unit: "",
            presets: [1000, 3000, 5000, 7000, 10_000],
            ..factor("acceleration", TuneIcon::Speed, 1.0)
        });
    }
    values.splice(readonly..readonly, more);
    values
}

fn show_tune(window: &MainWindow, values: Vec<Tune>) {
    let dash = window.global::<Dash>();
    let icons = window.global::<Icons>();
    let shown = dash.get_tune();
    let rows: Vec<TuneRow> = values
        .into_iter()
        .map(|value| TuneRow {
            key: value.key.into(),
            icon: match value.icon {
                TuneIcon::Fan => icons.get_fan(),
                TuneIcon::Speed => icons.get_speed(),
                TuneIcon::Flow => icons.get_flow(),
            },
            name: value.name.into(),
            value: value.value.into(),
            active: value.active,
            adjustable: value.adjustable,
            current: value.current,
            lowest: value.range.0,
            highest: value.range.1,
            small_step: value.steps.0,
            large_step: value.steps.1,
            scale: value.scale,
            unit: value.unit.into(),
            presets: ModelRc::from(value.presets),
        })
        .collect();
    let same = shown.row_count() == rows.len()
        && shown.iter().zip(&rows).all(|(shown, row)| {
            shown.key == row.key && shown.name == row.name && shown.value == row.value
        });
    if !same {
        // Rows stay in place, so scrolling isn't interrupted.
        if shown.row_count() == rows.len() {
            for (index, row) in rows.into_iter().enumerate() {
                shown.set_row_data(index, row);
            }
        } else {
            dash.set_tune(ModelRc::new(VecModel::from(rows)));
        }
    }
}

fn show_lanes(dash: &Dash, state: &State) {
    let busy = state.busy_lane.as_deref();
    let units: Vec<(&str, Vec<LaneRow>)> =
        state.printer.afc.as_ref().map_or_else(Vec::new, |afc| {
            afc.units()
                .into_iter()
                .map(|(unit, lanes)| {
                    let lanes = lanes.iter().map(|name| lane_row(afc, name, busy));
                    (unit, lanes.collect())
                })
                .collect()
        });
    let lanes: Vec<LaneRow> = units.iter().flat_map(|(_, lanes)| lanes.clone()).collect();
    // Replacing the models redraws all lanes, so only do it when one changed.
    let shown = dash.get_units();
    let same_units = shown.row_count() == units.len()
        && shown.iter().zip(&units).all(|(shown, (name, lanes))| {
            shown.name == name && shown.lanes.iter().eq(lanes.iter().cloned())
        });
    if same_units {
        return;
    }
    dash.set_lanes(ModelRc::new(VecModel::from(lanes)));
    dash.set_units(ModelRc::new(VecModel::from_iter(units.into_iter().map(
        |(name, lanes)| UnitRow {
            name: name.into(),
            lanes: ModelRc::new(VecModel::from(lanes)),
        },
    ))));
}

/// The filament color and the text color that is readable on it.
fn colors(lane: &Lane) -> (Color, Color) {
    let color = lane
        .color
        .filter(|_| lane.has_filament())
        .unwrap_or(EMPTY_COLOR);
    let [_, red, green, blue] = color.to_be_bytes();
    let luminance = 0.2126 * f32::from(red) + 0.7152 * f32::from(green) + 0.0722 * f32::from(blue);
    let ink = if luminance < 153.0 { 0xff } else { 0 };
    (
        Color::from_rgb_u8(red, green, blue),
        Color::from_rgb_u8(ink, ink, ink),
    )
}

fn lane_row(afc: &Afc, name: &str, busy: Option<&str>) -> LaneRow {
    let empty = Lane::default();
    let lane = afc.lane(name).unwrap_or(&empty);
    let (color, ink) = colors(lane);
    LaneRow {
        name: name.into(),
        material: if lane.has_filament() {
            lane.material.as_str().into()
        } else {
            tr("lane_empty").into()
        },
        weight: match lane.weight {
            Some(weight) if lane.has_filament() && weight > 0.0 => slint::format!("{weight:.0} g"),
            _ => SharedString::default(),
        },
        map: lane.map.as_str().into(),
        color,
        ink,
        loaded: afc.is_loaded(name),
        has_filament: lane.has_filament(),
        busy: busy == Some(name),
        fill: lane
            .weight
            .map_or(-1.0, |weight| (weight / 1000.0).clamp(0.0, 1.0)),
    }
}

/// Assumes that the rest prints as fast as the part so far.
fn remaining(printer: &Printer) -> SharedString {
    if printer.progress < 0.01 || printer.print_duration < 60.0 {
        return "-".into();
    }
    duration(printer.print_duration / printer.progress.min(1.0) - printer.print_duration)
}

fn headline(state: &State) -> (String, String, bool) {
    match &state.wifi {
        Wifi::Offline => return (tr("s_wifi_off").into(), String::new(), true),
        Wifi::Connecting => return (tr("s_wifi_connecting").into(), String::new(), false),
        Wifi::Failed(error) => return (tr("s_no_wifi").into(), error.clone(), true),
        Wifi::Connected { .. } => {}
    }
    match &state.link {
        Link::Connecting => return (tr("s_moonraker").into(), String::new(), false),
        Link::Failed(error) => return (tr("s_no_connection").into(), error.clone(), true),
        Link::Connected => {}
    }
    let printer = &state.printer;
    match printer.klippy.as_str() {
        "ready" => {}
        "startup" => return (tr("s_starting").into(), String::new(), false),
        "shutdown" => return (tr("s_shutdown").into(), first_line(printer), true),
        "error" => return (tr("s_error").into(), first_line(printer), true),
        _ => return (tr("s_disconnected").into(), String::new(), true),
    }
    let file = printer
        .filename
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .trim_end_matches(".gcode")
        .to_owned();
    match printer.print_state.as_str() {
        "printing" => (tr("s_printing").into(), file, false),
        "paused" => (tr("s_paused").into(), file, false),
        "complete" => (tr("s_complete").into(), file, false),
        "cancelled" => (tr("s_cancelled").into(), file, false),
        "error" => (tr("s_failed").into(), file, true),
        _ => (tr("s_ready").into(), String::new(), false),
    }
}

fn first_line(printer: &Printer) -> String {
    printer
        .message
        .lines()
        .next()
        .unwrap_or_default()
        .to_owned()
}

/// Rounds down so 100% only appears once the print is done.
fn percent(progress: f32) -> u32 {
    (progress.clamp(0.0, 1.0) * 100.0) as u32
}

fn duration(seconds: f32) -> SharedString {
    let minutes = seconds.max(0.0) as u32 / 60;
    if minutes >= 60 {
        slint::format!("{} h {:02} min", minutes / 60, minutes % 60)
    } else {
        slint::format!("{minutes} min")
    }
}

fn set_heater(heater: &Heater, value: impl Fn(SharedString), target: impl Fn(SharedString)) {
    value(match heater.temperature {
        Some(temperature) => slint::format!("{temperature:.1}°"),
        None => "-".into(),
    });
    target(if heater.target > 0.0 {
        tr_with("target", format_args!("{:.0}°", heater.target)).into()
    } else {
        tr("off").into()
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formatting() {
        assert_eq!(percent(0.999), 99);
        assert_eq!(percent(7.0), 100);
        assert_eq!(duration(59.0), "0 min");
        assert_eq!(duration(3_900.0), "1 h 05 min");
    }

    #[test]
    fn tune_lists_changeable_values_first() {
        let mut printer = Printer {
            pressure_advance: Some(0.045),
            ..Default::default()
        };
        for fan in ["controller_fan psu", "fan", "fan_generic side_fan"] {
            printer.fans.insert(fan.into(), 0.5);
        }
        let values = tune_values(&printer);
        let keys: Vec<_> = values.iter().map(|value| value.key.as_str()).collect();
        assert_eq!(
            keys,
            [
                "fan",
                "fan_generic side_fan",
                "flow",
                "speed",
                "pressure_advance",
                "controller_fan psu"
            ]
        );
        assert_eq!(values[1].name, "side fan");
        assert_eq!((values[4].value.as_str(), values[4].current), ("0.045", 45));
        assert!(!values[5].adjustable);
    }

    #[test]
    fn signal_bars() {
        assert_eq!([-40, -60, -70, -90].map(strength), [4, 3, 2, 1]);
    }

    #[test]
    fn headline_reports_the_first_problem() {
        let mut state = State::default();
        assert_eq!(headline(&state).0, "Wi-Fi is off");
        state.wifi = Wifi::Connected {
            ssid: "Workshop".into(),
            address: [10, 0, 0, 9].into(),
        };
        assert_eq!(headline(&state).0, "Connecting to Moonraker");
        state.link = Link::Connected;
        state.printer.klippy = "shutdown".into();
        state.printer.message = "MCU lost\nmore".into();
        assert_eq!(
            headline(&state),
            ("Klipper has shut down".into(), "MCU lost".into(), true)
        );
        state.printer.klippy = "ready".into();
        state.printer.print_state = "printing".into();
        state.printer.filename = "parts/benchy.gcode".into();
        assert_eq!(
            headline(&state),
            ("Printing".into(), "benchy".into(), false)
        );
    }
}
