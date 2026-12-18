use crate::{
    Dash, FileRow, I18n, Icons, LaneRow, LanguageRow, MainWindow, MotionRow, NetworkRow, OptionRow,
    Palette, PrintTool, PrinterRow, SavedPrinter, ShortcutRow, Swatch, TuneRow, UnitRow,
    camera::Feed,
    controller::Command,
    files::{Browser, Listing, Tool},
    locale::{self, LANGUAGES, tr, tr_with},
    printer::{Afc, Axis, Heater, JogDirection, JogStep, Lane, Leveling, Printer, Trend},
    settings::{
        ACCENTS, CameraRates, MAX_SHORTCUTS, MIN_BRIGHTNESS, Rotation, SHORTCUT_ICONS, Settings,
        Shortcut,
    },
    simulation::Scenario,
    state::{Link, Request, Save, Setup, Shared, State, Task, Wifi},
    thumbnail::Thumbnail,
    update::{Update, Want},
};
use slint::{
    Color, ComponentHandle, Image, Model, ModelNotify, ModelRc, ModelTracker, SharedString, Timer,
    TimerMode, VecModel,
};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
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
/// The shortest time between camera pictures. One a second is enough to watch a print,
/// and more would keep the device too busy for touch.
/// The dashboard's thumbnail in pixels, and the color behind it.
const THUMBNAIL: (u32, [u8; 3]) = (80, [0x2f; 3]);
/// The size of the file cards' pictures in pixels: each takes 3 bytes a pixel.
const CARD_PICTURE: u32 = 120;
/// Shorter filters would still list nearly everything.
const MIN_FILTER: usize = 3;
/// A lane without filament, as in Moondash.
const EMPTY_COLOR: u32 = 0x434343;
/// The choices of Moondash's lane dialog.
const MATERIALS: [&str; 7] = ["ABS", "ASA", "PETG", "PLA", "TPU", "PA", "PC"];
const SWATCHES: [u32; 33] = [
    0x000000, 0xffffff, 0x1a1818, 0x434343, 0x6d4c41, 0x8d6e63, 0xe53935, 0xf44336, 0xf4511e,
    0xff7043, 0xe66100, 0xfb8c00, 0xffb74d, 0xfdd835, 0xfff176, 0xc0ca33, 0x9ccc65, 0x7cb342,
    0x43a047, 0x66bb6a, 0x00897b, 0x26a69a, 0x00acc1, 0x4dd0e1, 0x039be5, 0x64b5f6, 0x1e88e5,
    0x3949ab, 0x5e35b1, 0x9575cd, 0x8e24aa, 0xd81b60, 0xf06292,
];

/// Connects the window to the shared state and the controller. The returned timer
/// keeps the display current while it is alive.
pub fn attach(
    window: &MainWindow,
    settings: &Settings,
    camera_rates: CameraRates,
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
    let mut settings = settings.clone();
    settings.migrate();
    let settings = &settings;
    let shortcuts = Rc::new(RefCell::new(settings.active_shortcuts()));
    attach_pages(
        window,
        settings,
        camera_rates,
        &shared,
        send.clone(),
        &camera_index,
    );
    attach_shortcuts(window, &shared, &shortcuts, send.clone());
    attach_lanes(window, &shared);
    let files = attach_files(window, &shared);

    let mut shown = State::default();
    show(window, &shown);
    show_setup(window, &shown);
    let mut camera = Camera {
        feed: None,
        index: camera_index,
    };
    show_shortcuts(window, &shortcuts.borrow(), &shown.printer);
    let mut new_filament = NewFilament::default();
    let mut preview = Preview::default();
    let weak = window.as_weak();
    let timer = Timer::default();
    timer.start(TimerMode::Repeated, INTERVAL, move || {
        let Some(window) = weak.upgrade() else { return };
        let relabel = language_changed.take();
        let state = {
            let mut state = shared.lock();
            state.tick_simulation();
            if *state == shown && !relabel {
                None
            } else {
                let current = state.clone();
                // These only announce a step once.
                if matches!(state.setup.task, Task::Joined | Task::Finished) {
                    state.setup.task = Task::None;
                }
                if state.save == Save::Done {
                    state.save = Save::None;
                }
                Some(current)
            }
        };
        if let Some(state) = state {
            show(&window, &state);
            // Each printer has its own.
            if state.host != shown.host {
                *shortcuts.borrow_mut() = state.shortcuts.clone();
            }
            // Remembered, for the list of printers.
            if let Some(name) = state.names.best()
                && state.printer_names.get(&state.host).map(String::as_str) != Some(name)
                && state.names != shown.names
            {
                send(Command::NamePrinter {
                    host: state.host.clone(),
                    name: name.into(),
                });
            }
            show_shortcuts(&window, &shortcuts.borrow(), &state.printer);
            if state.save == Save::Done && ["lane", "spool"].contains(&window.get_dialog().as_str())
            {
                window.set_dialog(SharedString::default());
            }
            new_filament.update(&state.printer);
            if new_filament.colored_elsewhere(&window, &state.printer) {
                window.set_dialog(SharedString::default());
            }
            if state.printer.afc != shown.printer.afc {
                files
                    .borrow()
                    .show_tools(&window, state.printer.afc.as_ref());
            }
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
        if window.get_dialog().is_empty()
            && !window.get_setup()
            && let Some(lane) = new_filament.take(&shown.printer)
        {
            window.global::<Dash>().set_asleep(false);
            open_lane(&window, &shared, &lane);
            new_filament.opened = Some(lane);
        }
        preview.update(&window, &shown);
        files.borrow_mut().update(&window);
        camera.update(&window, &shown.host);
    });
    timer
}

/// The cards of the files page, made when they are shown: a row kept for each of
/// hundreds of files would fill the device's internal memory with small texts.
#[derive(Default)]
struct FileCards {
    listing: RefCell<Listing>,
    /// By item; only those near the view.
    pictures: RefCell<HashMap<usize, Image>>,
    notify: ModelNotify,
}

impl Model for FileCards {
    type Data = FileRow;

    fn row_count(&self) -> usize {
        self.listing.borrow().items.len()
    }

    fn row_data(&self, row: usize) -> Option<FileRow> {
        let listing = self.listing.borrow();
        let item = listing.items.get(row)?;
        Some(FileRow {
            name: listing.shown_name(item).into(),
            path: listing.path(item).into(),
            folder: item.folder,
            detail: item.seconds.map(duration).unwrap_or_default(),
            picture: self
                .pictures
                .borrow()
                .get(&row)
                .cloned()
                .unwrap_or_default(),
        })
    }

    fn model_tracker(&self) -> &dyn ModelTracker {
        &self.notify
    }
}

impl FileCards {
    fn set(&self, listing: Listing) {
        *self.listing.borrow_mut() = listing;
        self.pictures.borrow_mut().clear();
        self.notify.reset();
    }

    fn sort(&self, by_name: bool) {
        self.listing.borrow_mut().sort(by_name);
        self.pictures.borrow_mut().clear();
        self.notify.reset();
    }

    fn set_picture(&self, row: usize, picture: Option<Image>) {
        let mut pictures = self.pictures.borrow_mut();
        let changed = match picture {
            Some(picture) => {
                pictures.insert(row, picture);
                true
            }
            None => pictures.remove(&row).is_some(),
        };
        drop(pictures);
        if changed {
            self.notify.row_changed(row);
        }
    }

    /// The item a file's path names.
    fn find(&self, path: &str) -> Option<usize> {
        let listing = self.listing.borrow();
        let name = match listing.folder.as_str() {
            "" => path,
            folder => path.strip_prefix(folder)?.strip_prefix('/')?,
        };
        listing
            .items
            .iter()
            .position(|item| !item.folder && listing.name(item) == name)
    }
}

/// The print files page. Only the cards in view keep their pictures.
#[derive(Default)]
struct FilesView {
    browser: Option<Browser>,
    host: String,
    cards: Rc<FileCards>,
    /// The first card in view and how many fit, as the page tells.
    shown: Rc<Cell<(usize, usize)>>,
    applied: (usize, usize),
    failed: HashSet<usize>,
    /// The tools of the file whose dialog is open, and their materials.
    tools: Vec<(Tool, String)>,
}

impl FilesView {
    fn open(&mut self, dash: &Dash, host: &str, folder: &str) {
        if self.host != host {
            self.browser = None;
        }
        if self.browser.is_none() {
            match Browser::start(host, CARD_PICTURE, THUMBNAIL.1) {
                Ok(browser) => {
                    self.browser = Some(browser);
                    self.host = host.into();
                }
                Err(error) => {
                    dash.set_files_status(tr_with("files_error", error).into());
                    return;
                }
            }
        }
        if self.cards.listing.borrow().folder != folder {
            self.show(dash, Listing::default());
        }
        if self.cards.row_count() == 0 {
            dash.set_files_status(tr("files_loading").into());
        }
        dash.set_files_folder(folder.into());
        if let Some(browser) = &self.browser {
            browser.list(folder);
        }
    }

    fn show(&mut self, dash: &Dash, mut listing: Listing) {
        listing.sort(dash.get_files_by_name());
        let empty = listing.items.is_empty();
        self.cards.set(listing);
        self.failed.clear();
        self.applied = (usize::MAX, 0);
        dash.set_files_status(if empty {
            tr("files_empty").into()
        } else {
            SharedString::default()
        });
    }

    fn sort(&mut self, by_name: bool) {
        self.cards.sort(by_name);
        self.failed.clear();
        self.applied = (usize::MAX, 0);
    }

    /// The lane each tool of the chosen file prints from.
    fn show_tools(&self, window: &MainWindow, afc: Option<&Afc>) {
        let dash = window.global::<Dash>();
        let Some(afc) = afc else {
            dash.set_file_tools(ModelRc::default());
            return;
        };
        let units = afc.units();
        let rows: Vec<PrintTool> = self
            .tools
            .iter()
            .map(|(tool, material)| {
                let name = format!("T{}", tool.index);
                let lane = units
                    .iter()
                    .enumerate()
                    .flat_map(|(unit, (_, lanes))| lanes.iter().map(move |lane| (unit, *lane)))
                    .find(|(_, lane)| afc.lane(lane).is_some_and(|lane| lane.maps(&name)));
                let held = lane.and_then(|(_, lane)| afc.lane(lane));
                let held = held.filter(|lane| lane.has_filament());
                let lane_color = held.and_then(|lane| lane.color).unwrap_or(EMPTY_COLOR);
                PrintTool {
                    name: name.as_str().into(),
                    material: material.as_str().into(),
                    // An empty lane, or one with another material.
                    mismatch: lane.is_some()
                        && held.is_none_or(|lane| {
                            !material.is_empty()
                                && !lane.material.is_empty()
                                && !lane.material.eq_ignore_ascii_case(material)
                        }),
                    color: rgb(tool.color),
                    ink: contrast(tool.color).0,
                    lane: lane.map_or("—", |(_, lane)| lane).into(),
                    lane_color: rgb(lane_color),
                    lane_ink: contrast(lane_color).0,
                    unit: lane.map_or(0, |(unit, _)| unit as i32),
                }
            })
            .collect();
        let chosen = dash.get_map_tool().name;
        if let Some(tool) = rows.iter().find(|tool| tool.name == chosen) {
            dash.set_map_tool(tool.clone());
        }
        dash.set_file_tools(ModelRc::new(VecModel::from(rows)));
    }

    /// Drops the pictures far from view and asks for those in view.
    fn follow_view(&mut self) {
        let (first, count) = self.shown.get();
        self.applied = (first, count);
        // The page already counts a row more than fits; each picture takes 43 KB.
        let keep = first..first + count;
        let far: Vec<usize> = (self.cards.pictures.borrow().keys())
            .filter(|row| !keep.contains(row))
            .copied()
            .collect();
        for row in far {
            self.cards.set_picture(row, None);
        }
        let Some(browser) = &self.browser else { return };
        let listing = self.cards.listing.borrow();
        let pictures = self.cards.pictures.borrow();
        let wanted = (first..first + count)
            .filter(|row| !pictures.contains_key(row) && !self.failed.contains(row))
            .filter_map(|row| {
                let item = listing.items.get(row)?;
                Some((listing.path(item), listing.picture(item)?))
            })
            .collect();
        browser.want_pictures(wanted);
    }

    fn update(&mut self, window: &MainWindow) {
        if window.get_page() != "files" && window.get_dialog() != "file" {
            // Frees the memory of the listing and the pictures.
            if self.browser.take().is_some() {
                self.cards.set(Listing::default());
            }
            return;
        }
        let Some(browser) = &self.browser else { return };
        let done = browser.take();
        let dash = window.global::<Dash>();
        if let Some((folder, listing)) = done.listing
            && dash.get_files_folder() == folder
        {
            match listing {
                Ok(listing) => self.show(&dash, listing),
                Err(error) => {
                    if self.cards.row_count() == 0 {
                        dash.set_files_status(tr_with("files_error", error).into());
                    }
                }
            }
        }
        for (path, picture) in done.pictures {
            let Some(row) = self.cards.find(&path) else {
                continue;
            };
            match picture {
                Some(picture) => self.cards.set_picture(row, Some(Image::from_rgb8(picture))),
                None => {
                    self.failed.insert(row);
                }
            }
        }
        if self.shown.get() != self.applied {
            self.follow_view();
        }
    }
}

fn attach_files(window: &MainWindow, shared: &Shared) -> Rc<RefCell<FilesView>> {
    let files = Rc::new(RefCell::new(FilesView::default()));
    let dash = window.global::<Dash>();
    dash.set_files(ModelRc::from(files.borrow().cards.clone()));
    let open = {
        let weak = window.as_weak();
        let files = files.clone();
        let shared = shared.clone();
        move |folder: &str| {
            let Some(window) = weak.upgrade() else { return };
            let host = shared.lock().host.clone();
            files
                .borrow_mut()
                .open(&window.global::<Dash>(), &host, folder);
        }
    };
    dash.on_open_files({
        let open = open.clone();
        move |folder| open(&folder)
    });
    dash.on_files_up({
        let open = open.clone();
        let weak = window.as_weak();
        move || {
            let Some(window) = weak.upgrade() else { return };
            let folder = window.global::<Dash>().get_files_folder();
            open(folder.rsplit_once('/').map_or("", |(parent, _)| parent));
        }
    });
    dash.on_sort_files({
        let weak = window.as_weak();
        let files = files.clone();
        move || {
            let Some(window) = weak.upgrade() else { return };
            let dash = window.global::<Dash>();
            dash.set_files_by_name(!dash.get_files_by_name());
            files.borrow_mut().sort(dash.get_files_by_name());
        }
    });
    dash.on_files_shown({
        let shown = files.borrow().shown.clone();
        move |first, count| shown.set((first.max(0) as usize, count.max(0) as usize))
    });
    dash.on_choose_file({
        let weak = window.as_weak();
        let files = files.clone();
        let shared = shared.clone();
        move |index| {
            let Some(window) = weak.upgrade() else { return };
            let cards = files.borrow().cards.clone();
            let Some(row) = cards.row_data(index as usize) else {
                return;
            };
            if row.folder {
                open(&row.path);
                return;
            }
            let listing = cards.listing.borrow();
            let Some(item) = listing.items.get(index as usize) else {
                return;
            };
            let dash = window.global::<Dash>();
            dash.set_file(row);
            dash.set_file_time(item.seconds.map(duration).unwrap_or_default());
            dash.set_file_filament(
                item.grams
                    .map(|grams| slint::format!("{grams:.0} g"))
                    .unwrap_or_default(),
            );
            // Slicers name each tool's material, as "ABS;PLA".
            let materials: Vec<&str> = listing.filament(item).split(';').map(str::trim).collect();
            let tools = listing
                .tools(item)
                .iter()
                .map(|tool| {
                    let material = match materials.as_slice() {
                        [only] => only,
                        all => all
                            .get(usize::from(tool.index))
                            .copied()
                            .unwrap_or_default(),
                    };
                    (*tool, material.to_owned())
                })
                .collect();
            drop(listing);
            files.borrow_mut().tools = tools;
            files
                .borrow()
                .show_tools(&window, shared.lock().printer.afc.as_ref());
            let listing = cards.listing.borrow();
            let Some(item) = listing.items.get(index as usize) else {
                return;
            };
            dash.set_file_layer(
                item.layer_height
                    .map(|height| slint::format!("{height:.2} mm"))
                    .unwrap_or_default(),
            );
            window.set_dialog("file".into());
        }
    });
    dash.on_map_lane({
        let weak = window.as_weak();
        let shared = shared.clone();
        move |lane| {
            let Some(window) = weak.upgrade() else { return };
            let tool = window.global::<Dash>().get_map_tool().name;
            shared.request(Request::MapLane(lane.into(), tool.into()));
            window.set_dialog("file".into());
        }
    });
    dash.on_start_print({
        let weak = window.as_weak();
        let shared = shared.clone();
        move |path| {
            let Some(window) = weak.upgrade() else { return };
            shared.request(Request::StartPrint(path.into()));
            window.set_dialog(SharedString::default());
            window.set_page("home".into());
        }
    });
    files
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
    camera_rates: CameraRates,
    shared: &Shared,
    send: impl Fn(Command) + Clone + 'static,
    camera_index: &Rc<Cell<usize>>,
) {
    let dash = window.global::<Dash>();
    dash.set_version(env!("CARGO_PKG_VERSION").into());
    dash.on_check_update({
        let shared = shared.clone();
        move || shared.lock().update.wanted = Some(Want::Check)
    });
    dash.on_install_update({
        let shared = shared.clone();
        move || shared.lock().update.wanted = Some(Want::Install)
    });
    dash.set_brightness(settings.brightness.clamp(MIN_BRIGHTNESS, 100).into());
    dash.set_sleep_minutes(settings.sleep_minutes.into());
    dash.set_rotation(settings.rotation.degrees());
    apply_theme(window, settings.light, settings.accent);
    dash.set_accents(ModelRc::new(VecModel::from_iter(ACCENTS.map(rgb))));
    dash.on_switch_printer({
        let send = send.clone();
        move |host| send(Command::SwitchPrinter(host.into()))
    });
    dash.on_forget_printer({
        let send = send.clone();
        move |host| send(Command::ForgetPrinter(host.into()))
    });
    dash.on_set_theme({
        let send = send.clone();
        let weak = window.as_weak();
        move |light, index| {
            let Some(window) = weak.upgrade() else { return };
            let accent = ACCENTS[(index.max(0) as usize).min(ACCENTS.len() - 1)];
            apply_theme(&window, light, accent);
            send(Command::SetTheme { light, accent });
        }
    });
    dash.set_camera_fps(camera_rates.chosen(settings.camera_fps).into());
    dash.set_camera_max_fps(camera_rates.chosen(camera_rates.max).into());
    dash.on_set_camera_fps({
        let send = send.clone();
        let weak = window.as_weak();
        move |fps| {
            let Some(window) = weak.upgrade() else { return };
            let fps = camera_rates.chosen(fps.clamp(1, 255) as u8);
            window.global::<Dash>().set_camera_fps(fps.into());
            send(Command::SetCameraFps(fps));
        }
    });
    dash.on_rotate({
        let send = send.clone();
        let weak = window.as_weak();
        move |degrees| {
            let Some(window) = weak.upgrade() else { return };
            // Whoever draws the window turns it.
            window.global::<Dash>().set_rotation(degrees);
            send(Command::SetRotation(Rotation::from_degrees(degrees)));
        }
    });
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
    dash.on_restart({
        let send = send.clone();
        move || send(Command::Restart)
    });
    dash.on_reset(move || send(Command::Reset));
    dash.on_dismiss_notice({
        let shared = shared.clone();
        move || shared.lock().notice = None
    });
    dash.on_simulate({
        let shared = shared.clone();
        move |name| {
            if let Some(scenario) = Scenario::parse(&name) {
                shared.lock().toggle_simulation(scenario);
            }
        }
    });
    dash.on_insert_filament({
        let shared = shared.clone();
        move || shared.lock().insert_filament()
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
    dash.on_motion_home({
        let request = request.clone();
        move || request(Request::Home)
    });
    dash.on_motion_jog({
        let request = request.clone();
        move |axis, direction, step| {
            let axis = match axis.as_str() {
                "X" => Axis::X,
                "Y" => Axis::Y,
                "Z" => Axis::Z,
                _ => return,
            };
            let direction = match direction {
                -1 => JogDirection::Negative,
                1 => JogDirection::Positive,
                _ => return,
            };
            let step = match step {
                0 => JogStep::Tenth,
                1 => JogStep::One,
                2 => JogStep::Five,
                3 => JogStep::Ten,
                _ => return,
            };
            request(Request::Jog {
                axis,
                direction,
                step,
            });
        }
    });
    dash.on_motion_level({
        let request = request.clone();
        move |command| {
            if let Some(leveling) = [
                Leveling::QuadGantry,
                Leveling::ZTilt,
                Leveling::BedMesh,
                Leveling::BedTilt,
                Leveling::ScrewsTilt,
                Leveling::BedScrews,
                Leveling::Delta,
            ]
            .into_iter()
            .find(|leveling| leveling.command() == command.as_str())
            {
                request(Request::Level(leveling));
            }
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

fn glyph(window: &MainWindow, icon: &str) -> SharedString {
    let index = SHORTCUT_ICONS.iter().position(|name| *name == icon);
    let glyphs = window.global::<Icons>().get_choices();
    glyphs
        .row_data(index.unwrap_or_default())
        .unwrap_or_default()
}

fn attach_shortcuts(
    window: &MainWindow,
    shared: &Shared,
    shortcuts: &Rc<RefCell<Vec<Shortcut>>>,
    send: impl Fn(Command) + Clone + 'static,
) {
    let dash = window.global::<Dash>();
    dash.set_most_shortcuts(MAX_SHORTCUTS as i32);
    let editing = Rc::new(Cell::new(None));
    dash.on_glyph({
        let weak = window.as_weak();
        move |icon| {
            weak.upgrade()
                .map(|window| glyph(&window, &icon))
                .unwrap_or_default()
        }
    });
    dash.on_run_shortcut({
        let shared = shared.clone();
        let shortcuts = shortcuts.clone();
        move |index| {
            if let Some(shortcut) = shortcuts.borrow().get(index as usize) {
                let value = shared.lock().printer.sensor(&shortcut.sensor);
                let script = shortcut.script(shortcut.is_active(value));
                shared.request(Request::Macro(script.into()));
            }
        }
    });
    dash.on_open_shortcut({
        let weak = window.as_weak();
        let shortcuts = shortcuts.clone();
        let editing = editing.clone();
        move |index| {
            let Some(window) = weak.upgrade() else { return };
            let existing = shortcuts.borrow().get(index as usize).cloned();
            editing.set(existing.is_some().then_some(index as usize));
            let shortcut = existing.unwrap_or_else(|| Shortcut {
                icon: SHORTCUT_ICONS[0].into(),
                ..Default::default()
            });
            let dash = window.global::<Dash>();
            dash.set_edit_glyph(glyph(&window, &shortcut.icon));
            dash.set_edit_name(shortcut.name.into());
            dash.set_edit_icon(shortcut.icon.into());
            dash.set_edit_inactive(shortcut.inactive.into());
            dash.set_edit_active(shortcut.active.into());
            dash.set_edit_sensor(shortcut.sensor.into());
            dash.set_edit_error(SharedString::default());
        }
    });
    dash.on_find_options({
        let weak = window.as_weak();
        let shared = shared.clone();
        move |field, filter| {
            let Some(window) = weak.upgrade() else { return };
            let option = |label: &str, icon| OptionRow {
                label: label.into(),
                icon,
            };
            let mut filter = filter.trim().to_lowercase();
            if filter.chars().count() < MIN_FILTER {
                filter.clear();
            }
            let mut options = Vec::new();
            // "None", where the field may stay empty.
            if field == "active" || field == "sensor" {
                options.push(option("", SharedString::default()));
            }
            if field == "icon" {
                options.extend(SHORTCUT_ICONS.map(|icon| option(icon, glyph(&window, icon))));
            } else {
                let state = shared.lock();
                let names = if field == "sensor" {
                    &state.printer.sensors
                } else {
                    &state.printer.macros
                };
                options.extend(
                    names
                        .iter()
                        .filter(|name| name.to_lowercase().starts_with(&filter))
                        .map(|name| option(name, SharedString::default())),
                );
            }
            window
                .global::<Dash>()
                .set_options(ModelRc::new(VecModel::from(options)));
        }
    });
    dash.on_save_shortcut({
        let weak = window.as_weak();
        let shared = shared.clone();
        let shortcuts = shortcuts.clone();
        let send = send.clone();
        move || {
            let Some(window) = weak.upgrade() else {
                return false;
            };
            let dash = window.global::<Dash>();
            let shortcut = Shortcut {
                name: dash.get_edit_name().trim().into(),
                icon: dash.get_edit_icon().into(),
                inactive: dash.get_edit_inactive().trim().into(),
                active: dash.get_edit_active().trim().into(),
                sensor: dash.get_edit_sensor().into(),
            };
            if let Err(error) = shortcut.validate() {
                dash.set_edit_error(error.into());
                return false;
            }
            let mut shortcuts = shortcuts.borrow_mut();
            match editing.get() {
                Some(index) if index < shortcuts.len() => shortcuts[index] = shortcut,
                _ if shortcuts.len() < MAX_SHORTCUTS => shortcuts.push(shortcut),
                _ => return true,
            }
            show_shortcuts(&window, &shortcuts, &shared.lock().printer);
            send(Command::SetShortcuts(shortcuts.clone()));
            true
        }
    });
    dash.on_remove_shortcut({
        let weak = window.as_weak();
        let shared = shared.clone();
        let shortcuts = shortcuts.clone();
        move |index| {
            let Some(window) = weak.upgrade() else { return };
            let mut shortcuts = shortcuts.borrow_mut();
            if (index as usize) < shortcuts.len() {
                shortcuts.remove(index as usize);
            }
            show_shortcuts(&window, &shortcuts, &shared.lock().printer);
            send(Command::SetShortcuts(shortcuts.clone()));
        }
    });
}

fn show_shortcuts(window: &MainWindow, shortcuts: &[Shortcut], printer: &Printer) {
    let rows: Vec<_> = shortcuts
        .iter()
        .map(|shortcut| ShortcutRow {
            name: shortcut.name.as_str().into(),
            icon: glyph(window, &shortcut.icon),
            detail: if shortcut.active.is_empty() {
                shortcut.inactive.as_str().into()
            } else {
                slint::format!("{} / {}", shortcut.inactive, shortcut.active)
            },
            active: shortcut.is_active(printer.sensor(&shortcut.sensor)),
        })
        .collect();
    let dash = window.global::<Dash>();
    if !dash.get_shortcuts().iter().eq(rows.iter().cloned()) {
        dash.set_shortcuts(ModelRc::new(VecModel::from(rows)));
    }
}

/// Notices filament that was put into a lane. As in Moondash, its dialog opens once the
/// material and weight are known but the color isn't.
#[derive(Default)]
struct NewFilament {
    present: HashMap<String, bool>,
    waiting: HashSet<String>,
    /// The lane whose dialog opened by itself; it closes again once another tool,
    /// such as the web interface, gives the lane a color.
    opened: Option<String>,
}

impl NewFilament {
    fn is_busy(printer: &Printer) -> bool {
        matches!(printer.print_state.as_str(), "printing" | "paused")
    }

    fn update(&mut self, printer: &Printer) {
        let Some(afc) = &printer.afc else {
            *self = Self::default();
            return;
        };
        let mut present = HashMap::new();
        for name in afc.units().into_iter().flat_map(|(_, lanes)| lanes) {
            let Some(lane) = afc.lane(name) else { continue };
            let filled = lane.has_filament();
            if !filled {
                self.waiting.remove(name);
            } else if self.present.get(name) == Some(&false) && !Self::is_busy(printer) {
                self.waiting.insert(name.into());
            }
            present.insert(name.into(), filled);
        }
        self.present = present;
    }

    /// Whether the dialog that opened for new filament should close, as its lane got
    /// a color elsewhere.
    fn colored_elsewhere(&mut self, window: &MainWindow, printer: &Printer) -> bool {
        let Some(name) = &self.opened else {
            return false;
        };
        if window.get_dialog() != "lane" || window.global::<Dash>().get_edit_lane().name != name {
            self.opened = None;
            return false;
        }
        let colored = printer
            .afc
            .as_ref()
            .and_then(|afc| afc.lane(name))
            .is_some_and(|lane| lane.color.is_some());
        if !colored || window.global::<Dash>().get_saving() {
            return false;
        }
        self.opened = None;
        true
    }

    /// The lane whose dialog should open now.
    fn take(&mut self, printer: &Printer) -> Option<String> {
        let afc = printer.afc.as_ref()?;
        if Self::is_busy(printer) {
            return None;
        }
        let ready = self.waiting.iter().find(|name| {
            afc.lane(name).is_some_and(|lane| {
                lane.color.is_none() && !lane.material.is_empty() && lane.weight.is_some()
            })
        })?;
        let ready = ready.clone();
        self.waiting.take(&ready)
    }
}

fn attach_lanes(window: &MainWindow, shared: &Shared) {
    let dash = window.global::<Dash>();
    dash.set_swatches(swatches(SWATCHES));
    window.on_open_lane({
        let weak = window.as_weak();
        let shared = shared.clone();
        move |name| {
            if let Some(window) = weak.upgrade() {
                open_lane(&window, &shared, &name);
            }
        }
    });
    window.on_open_runout({
        let weak = window.as_weak();
        let shared = shared.clone();
        move |name| {
            let Some(window) = weak.upgrade() else { return };
            let mut state = shared.lock();
            let Some(afc) = &state.printer.afc else {
                return;
            };
            let runout = afc.lane(&name).and_then(Lane::runout);
            let units = afc.units();
            let holds = |lane: &str| units.iter().position(|(_, lanes)| lanes.contains(&lane));
            let unit = runout.or(Some(&name)).and_then(holds).unwrap_or_default();
            let dash = window.global::<Dash>();
            dash.set_edit_lane(lane_row(afc, &name, &state.busy_lanes));
            dash.set_edit_runout(runout.unwrap_or("NONE").into());
            dash.set_runout_unit(unit as i32);
            state.save = Save::None;
            window.set_dialog("spool".into());
        }
    });
    dash.on_choose_color({
        let weak = window.as_weak();
        move |color| {
            if let Some(window) = weak.upgrade() {
                set_edit_color(&window.global::<Dash>(), number(color));
            }
        }
    });
    dash.on_save_lane({
        let weak = window.as_weak();
        let shared = shared.clone();
        move || {
            let Some(window) = weak.upgrade() else { return };
            let dash = window.global::<Dash>();
            shared.request(Request::EditLane {
                lane: dash.get_edit_lane().name.into(),
                material: dash.get_edit_material().into(),
                color: number(dash.get_edit_color()),
                weight: dash.get_edit_weight().try_into().ok(),
            });
        }
    });
    dash.on_save_runout({
        let weak = window.as_weak();
        let shared = shared.clone();
        move || {
            let Some(window) = weak.upgrade() else { return };
            let dash = window.global::<Dash>();
            shared.request(Request::SetRunout(
                dash.get_edit_lane().name.into(),
                dash.get_edit_runout().into(),
            ));
        }
    });
}

fn open_lane(window: &MainWindow, shared: &Shared, name: &str) {
    let mut state = shared.lock();
    let Some(afc) = &state.printer.afc else {
        return;
    };
    let Some(lane) = afc.lane(name) else { return };
    let dash = window.global::<Dash>();
    let mut materials: Vec<&str> = MATERIALS.into();
    if !lane.material.is_empty()
        && !materials
            .iter()
            .any(|material| material.eq_ignore_ascii_case(&lane.material))
    {
        materials.insert(0, &lane.material);
    }
    dash.set_materials(ModelRc::new(VecModel::from_iter(
        materials.into_iter().map(SharedString::from),
    )));
    let color = lane.color.unwrap_or(EMPTY_COLOR);
    // Colors of the other lanes in the same unit, for spools of the same kind.
    let units = afc.units();
    let mut others: Vec<u32> = units
        .iter()
        .filter(|(_, lanes)| lanes.contains(&name))
        .flat_map(|(_, lanes)| lanes)
        .filter(|other| **other != name)
        .filter_map(|other| afc.lane(other).filter(|lane| lane.has_filament())?.color)
        .collect();
    if !SWATCHES.contains(&color) {
        others.push(color);
    }
    let mut seen = HashSet::new();
    others.retain(|color| seen.insert(*color));
    dash.set_other_colors(swatches(others));
    dash.set_edit_lane(lane_row(afc, name, &state.busy_lanes));
    dash.set_edit_material(lane.material.as_str().into());
    dash.set_edit_weight(lane.weight.map_or(-1, |weight| weight.round() as i32));
    set_edit_color(&dash, color);
    state.save = Save::None;
    window.set_dialog("lane".into());
}

fn swatches(colors: impl IntoIterator<Item = u32>) -> ModelRc<Swatch> {
    let colors = colors.into_iter().map(|color| Swatch { fill: rgb(color) });
    ModelRc::new(VecModel::from_iter(colors))
}

fn set_edit_color(dash: &Dash, color: u32) {
    dash.set_edit_color(rgb(color));
    dash.set_edit_ink(contrast(color).0);
    dash.set_edit_hex(slint::format!("#{color:06X}"));
}

fn rgb(color: u32) -> Color {
    Color::from_argb_encoded(0xff00_0000 | color)
}

fn number(color: Color) -> u32 {
    color.as_argb_encoded() & 0xff_ffff
}

/// The picture of the file being printed.
#[derive(Default)]
struct Preview {
    /// The printer and the file.
    of: Option<(String, String)>,
    loading: Option<Thumbnail>,
}

impl Preview {
    fn update(&mut self, window: &MainWindow, state: &State) {
        let dash = window.global::<Dash>();
        let file = &state.printer.filename;
        // The simulated file isn't on the printer.
        let wanted = dash.get_print_active() && !file.is_empty() && !state.is_simulating();
        let same = |(host, shown): &(String, String)| *host == state.host && shown == file;
        if !wanted {
            // Kept during a short loss of the connection.
            if dash.get_online() && self.of.take().is_some() {
                self.loading = None;
                dash.set_thumbnail(Image::default());
            }
        } else if !self.of.as_ref().is_some_and(same) {
            self.of = Some((state.host.clone(), file.clone()));
            dash.set_thumbnail(Image::default());
            let (size, background) = THUMBNAIL;
            self.loading = Thumbnail::load(&state.host, file, size, background)
                .inspect_err(|error| log::warn!("thumbnail: {error}"))
                .ok();
        }
        if let Some(picture) = self.loading.as_ref().and_then(Thumbnail::take) {
            dash.set_thumbnail(Image::from_rgb8(picture));
            self.loading = None;
        }
    }
}

/// Width and height.
type Space = (u32, u32);

/// Runs the camera only while it is visible.
struct Camera {
    /// With the camera, the space and the pictures per second it was started for.
    feed: Option<(Feed, (usize, Space, bool, i32))>,
    index: Rc<Cell<usize>>,
}

impl Camera {
    fn update(&mut self, window: &MainWindow, host: &str) {
        let dash = window.global::<Dash>();
        let wanted = window.get_camera_shown();
        // Without a printer there's nothing to ask.
        let wanted = wanted && !host.is_empty() && dash.get_online();
        let index = self.index.get();
        let space = (
            window.get_camera_width().max(1.0) as u32,
            window.get_camera_height().max(1.0) as u32,
        );
        let cover = window.get_camera_cover();
        let fps = dash
            .get_camera_fps()
            .clamp(1, dash.get_camera_max_fps().max(1));
        if self
            .feed
            .as_ref()
            .is_some_and(|(_, running)| !wanted || *running != (index, space, cover, fps))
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
            let interval = Duration::from_secs(1) / fps as u32;
            match Feed::start(host, index, space, cover, interval) {
                Ok(feed) => self.feed = Some((feed, (index, space, cover, fps))),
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

fn show_update(dash: &Dash, update: &Update) {
    if !update.running.is_empty() {
        dash.set_version(update.running.as_str().into());
    }
    let version = update
        .available
        .as_ref()
        .map(|release| release.version.as_str());
    dash.set_update_version(version.unwrap_or_default().into());
    dash.set_update_status(
        if update.checking {
            tr("update_checking").into()
        } else if let Some(version) = version {
            tr_with("update_new", version)
        } else if let Some(error) = &update.error {
            error.clone()
        } else if update.checked {
            tr("update_current").into()
        } else {
            tr("update_unknown").into()
        }
        .into(),
    );
    if let Some(version) = version {
        dash.set_update_question(tr_with("update_question", version).into());
        dash.set_update_installing(tr_with("update_installing", version).into());
    }
    dash.set_update_progress(update.progress.unwrap_or(-1.0));
}

fn show(window: &MainWindow, state: &State) {
    show_update(&window.global::<Dash>(), &state.update);
    let (title, detail, problem) = headline(state);
    let printer = &state.printer;
    let dash = window.global::<Dash>();
    let online = state.link == Link::Connected && matches!(state.wifi, Wifi::Connected { .. });
    window.set_printer_host(state.host.as_str().into());
    // The printer in use's own name as soon as it's known, else the remembered one.
    let name = |host: &String| {
        let live = (*host == state.host).then(|| state.names.best()).flatten();
        let saved = state.printer_names.get(host).map(String::as_str);
        SharedString::from(live.or(saved).unwrap_or_default())
    };
    let printers: Vec<SavedPrinter> = state
        .printers
        .iter()
        .map(|host| SavedPrinter {
            host: host.into(),
            name: name(host),
        })
        .collect();
    if !dash.get_printers().iter().eq(printers.iter().cloned()) {
        dash.set_printers(ModelRc::new(VecModel::from(printers)));
    }
    let active = name(&state.host);
    dash.set_printer_name(if active.is_empty() {
        state.host.as_str().into()
    } else {
        active
    });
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
    dash.set_remaining(remaining(printer));
    dash.set_layer(match (printer.layer, printer.layers) {
        (Some(layer), Some(layers)) => tr_with("layer", format_args!("{layer}/{layers}")).into(),
        (Some(layer), None) => tr_with("layer", layer).into(),
        _ => tr_with("elapsed", duration(printer.print_duration)).into(),
    });
    set_heater(
        &printer.nozzle,
        |value| dash.set_nozzle(value),
        |value| dash.set_nozzle_target(value),
    );
    dash.set_nozzle_set(printer.nozzle.target as i32);
    dash.set_nozzle_trend(trend(printer.nozzle.trend()));
    set_heater(
        &printer.bed,
        |value| dash.set_bed(value),
        |value| dash.set_bed_target(value),
    );
    dash.set_bed_set(printer.bed.target as i32);
    dash.set_bed_trend(trend(printer.bed.trend()));
    dash.set_speed(slint::format!("{:.0}%", printer.speed * 100.0));
    dash.set_speed_set((printer.speed * 100.0).round() as i32);
    dash.set_ready(online && printer.klippy == "ready");
    dash.set_motion_enabled(
        online
            && printer.klippy == "ready"
            && !matches!(printer.print_state.as_str(), "printing" | "paused")
            && !state.is_simulating(),
    );
    dash.set_x_homed(printer.is_homed(Axis::X));
    dash.set_y_homed(printer.is_homed(Axis::Y));
    dash.set_z_homed(printer.is_homed(Axis::Z));
    dash.set_notice(state.notice.as_deref().unwrap_or_default().into());
    dash.set_has_afc(printer.afc.is_some());
    dash.set_simulating(state.is_simulating());
    dash.set_simulated(ModelRc::from(
        [
            Scenario::Print,
            Scenario::Afc,
            Scenario::Error,
            Scenario::Offline,
        ]
        .map(|scenario| state.simulates(scenario)),
    ));
    dash.set_saving(state.save == Save::Running);
    dash.set_save_error(match &state.save {
        Save::Failed(error) => error.as_str().into(),
        _ => SharedString::default(),
    });
    show_lanes(&dash, state);
    show_motion(window, &printer.levelings, online);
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
    let mut values = vec![
        Tune {
            name: tr("speed").into(),
            ..factor("speed", TuneIcon::Speed, printer.speed)
        },
        Tune {
            name: tr("flow").into(),
            ..factor("flow", TuneIcon::Flow, printer.flow)
        },
    ];
    if let Some(advance) = printer.pressure_advance {
        values.push(Tune {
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
        values.push(Tune {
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
    let mut fans: Vec<Tune> = printer
        .fans
        .iter()
        .map(|(object, speed)| fan(object, *speed))
        .collect();
    fans.sort_by_key(|fan| (!fan.adjustable, fan.key != "fan", fan.name.to_lowercase()));
    values.extend(fans);
    values
}

impl Tune {
    /// The heading this belongs under.
    fn section(&self) -> &'static str {
        match (self.icon, self.adjustable) {
            (TuneIcon::Fan, true) => "tune_fans",
            (TuneIcon::Fan, false) => "tune_automatic",
            _ => "tune_print",
        }
    }
}

fn show_tune(window: &MainWindow, values: Vec<Tune>) {
    let dash = window.global::<Dash>();
    let icons = window.global::<Icons>();
    let shown = dash.get_tune();
    let mut section = "";
    let rows: Vec<TuneRow> = values
        .into_iter()
        .map(|value| TuneRow {
            heading: if std::mem::replace(&mut section, value.section()) == section {
                SharedString::default()
            } else {
                tr(section).into()
            },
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
            shown.key == row.key
                && shown.name == row.name
                && shown.value == row.value
                && shown.heading == row.heading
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

fn show_motion(window: &MainWindow, levelings: &[Leveling], online: bool) {
    let dash = window.global::<Dash>();
    let icons = window.global::<Icons>();
    let rows: Vec<MotionRow> = if online {
        levelings
            .iter()
            .map(|leveling| MotionRow {
                label: tr(leveling.text()).into(),
                short: tr(leveling.short_text()).into(),
                icon: match leveling {
                    Leveling::QuadGantry => icons.get_quad_gantry(),
                    Leveling::ZTilt => icons.get_z_tilt(),
                    Leveling::BedMesh => icons.get_bed_mesh(),
                    Leveling::BedTilt => icons.get_bed_tilt(),
                    Leveling::ScrewsTilt => icons.get_screws_tilt(),
                    Leveling::BedScrews => icons.get_bed_screws(),
                    Leveling::Delta => icons.get_delta(),
                },
                command: leveling.command().into(),
            })
            .collect()
    } else {
        Vec::new()
    };
    let shown = dash.get_levelings();
    if shown.row_count() == rows.len() && shown.iter().zip(&rows).all(|(shown, row)| shown == *row)
    {
        return;
    }
    dash.set_levelings(ModelRc::new(VecModel::from(rows)));
}

fn show_lanes(dash: &Dash, state: &State) {
    let busy = &state.busy_lanes;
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
    // Replacing the models redraws all lanes, so only do it when one changed.
    let shown = dash.get_units();
    let same_units = shown.row_count() == units.len()
        && shown.iter().zip(&units).all(|(shown, (name, lanes))| {
            shown.name == name && shown.lanes.iter().eq(lanes.iter().cloned())
        });
    if same_units {
        return;
    }
    dash.set_units(ModelRc::new(VecModel::from_iter(units.into_iter().map(
        |(name, lanes)| UnitRow {
            name: name.into(),
            lanes: ModelRc::new(VecModel::from(lanes)),
        },
    ))));
}

/// Text that is readable on a color, and a tint to set buttons apart from it.
/// 1 while heating up, -1 while cooling down, otherwise 0.
fn trend(trend: Trend) -> i32 {
    match trend {
        Trend::Heating => 1,
        Trend::Cooling => -1,
        Trend::Steady => 0,
    }
}

/// Sets the colors of the whole interface.
fn apply_theme(window: &MainWindow, light: bool, accent: u32) {
    let accent = if ACCENTS.contains(&accent) {
        accent
    } else {
        ACCENTS[0]
    };
    let dash = window.global::<Dash>();
    dash.set_light(light);
    dash.set_accent_index(ACCENTS.iter().position(|&a| a == accent).unwrap_or(0) as i32);
    let palette = window.global::<Palette>();
    palette.set_accent(rgb(accent));
    palette.set_info(rgb(accent));
    palette.set_on_accent(contrast(accent).0);
    // Background, surface, raised, divider, ink, muted, error and success.
    let colors = if light {
        [
            0xf2f2f2, 0xffffff, 0xe6e6e6, 0xc8c8c8, 0x1c1c1c, 0x5f5f5f, 0xb3261e, 0x2e7d32,
        ]
    } else {
        [
            0x121212, 0x212121, 0x2f2f2f, 0x454545, 0xffffff, 0xbdbdbd, 0xcf6679, 0x4caf50,
        ]
    }
    .map(rgb);
    palette.set_background(colors[0]);
    palette.set_surface(colors[1]);
    palette.set_raised(colors[2]);
    palette.set_divider(colors[3]);
    palette.set_ink(colors[4]);
    palette.set_muted(colors[5]);
    palette.set_error(colors[6]);
    palette.set_success(colors[7]);
    palette.set_heating(rgb(if light { 0xd32f2f } else { 0xef5350 }));
    palette.set_cooling(rgb(if light { 0x0277bd } else { 0x4fc3f7 }));
}

fn contrast(color: u32) -> (Color, Color) {
    let [_, red, green, blue] = color.to_be_bytes();
    let luminance = 0.2126 * f32::from(red) + 0.7152 * f32::from(green) + 0.0722 * f32::from(blue);
    if luminance < 153.0 {
        (rgb(0xff_ffff), Color::from_argb_u8(41, 255, 255, 255))
    } else {
        (rgb(0), Color::from_argb_u8(31, 0, 0, 0))
    }
}

fn lane_row(afc: &Afc, name: &str, busy: &[(String, &'static str)]) -> LaneRow {
    let empty = Lane::default();
    let lane = afc.lane(name).unwrap_or(&empty);
    let color = lane.color.filter(|_| lane.has_filament());
    let color = color.unwrap_or(EMPTY_COLOR);
    let (ink, overlay) = contrast(color);
    LaneRow {
        name: name.into(),
        material: if lane.material.is_empty() {
            tr("lane_empty").into()
        } else {
            lane.material.as_str().into()
        },
        weight: lane.weight.map_or_else(SharedString::default, |weight| {
            slint::format!("{weight:.0} g")
        }),
        color: rgb(color),
        ink,
        overlay,
        loaded: afc.is_loaded(name),
        has_filament: lane.has_filament(),
        has_runout: lane.runout().is_some(),
        busy: busy
            .iter()
            .find(|(lane, _)| lane == name)
            .map_or("", |(_, kind)| kind)
            .into(),
        fill: lane
            .weight
            .map_or(-1.0, |weight| (weight / 1000.0).clamp(0.0, 1.0)),
        map: lane.map.as_str().into(),
    }
}

/// Assumes that the rest prints as fast as the part so far.
fn remaining(printer: &Printer) -> SharedString {
    if printer.progress < 0.01 || printer.print_duration < 60.0 {
        return SharedString::default();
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
        Some(temperature) => slint::format!("{temperature:.0}°"),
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
    fn tune_is_sorted_by_kind() {
        let mut printer = Printer {
            pressure_advance: Some(0.045),
            ..Default::default()
        };
        for fan in [
            "controller_fan psu",
            "fan",
            "fan_generic Aux",
            "fan_generic side_fan",
            "heater_fan hotend",
        ] {
            printer.fans.insert(fan.into(), 0.5);
        }
        let values = tune_values(&printer);
        let keys: Vec<_> = values.iter().map(|value| value.key.as_str()).collect();
        assert_eq!(
            keys,
            [
                "speed",
                "flow",
                "pressure_advance",
                "fan",
                "fan_generic Aux",
                "fan_generic side_fan",
                "heater_fan hotend",
                "controller_fan psu",
            ]
        );
        assert_eq!(values[5].name, "side fan");
        assert_eq!((values[2].value.as_str(), values[2].current), ("0.045", 45));
        assert!(values[5].adjustable && !values[6].adjustable);
    }

    #[test]
    fn new_filament_without_a_color_opens_its_dialog() {
        let mut printer = Printer::default();
        printer.set_objects(&["AFC".into()]);
        let mut new = NewFilament::default();
        let mut step = |text: &str| {
            printer.apply(&serde_json::from_str(text).unwrap());
            new.update(&printer);
            new.take(&printer)
        };
        let empty = r#"{"AFC":{"lanes":["lane1"]},"AFC_stepper lane1":{"prep":false,"load":false,"color":"","material":"","weight":null}}"#;
        assert_eq!(step(empty), None);
        assert_eq!(step(r#"{"AFC_stepper lane1":{"prep":true}}"#), None);
        let known = r#"{"AFC_stepper lane1":{"material":"PLA","weight":1000}}"#;
        assert_eq!(step(known), Some("lane1".into()));
        assert_eq!(step(known), None);
        assert_eq!(step(empty), None);
        let colored = r##"{"AFC_stepper lane1":{"prep":true,"material":"PLA","weight":1000,"color":"#FF0000"}}"##;
        assert_eq!(step(colored), None);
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
