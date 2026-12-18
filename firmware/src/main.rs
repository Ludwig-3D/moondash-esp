mod board;
mod crash;
mod drivers;
mod store;
mod touch;
mod update;
mod wifi;

use board::Parts;
use esp_idf_svc::{
    hal::{peripherals::Peripherals, reset},
    log::EspLogger,
    nvs::EspDefaultNvsPartition,
    sys,
};
use moondash_esp_app::{Dash, DeviceInfo, MainWindow, controller, settings::Rotation, state::Shared, view};
use slint::{
    ComponentHandle, ModelRc, PhysicalSize, PlatformError, VecModel,
    platform::{
        Platform, WindowAdapter, WindowEvent,
        software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
    },
};
use std::{
    error::Error,
    rc::Rc,
    thread,
    time::{Duration, Instant},
};
use store::Store;
use wifi::Wifi;

/// How often touch is checked while nothing moves on screen.
const IDLE_DELAY: Duration = Duration::from_millis(10);
const UI_PRIORITY: u32 = 6;
const REPORT_INTERVAL: Duration = Duration::from_secs(60);
/// How often the developer page's device information is renewed.
const INFO_INTERVAL: Duration = Duration::from_secs(2);

struct Board {
    window: Rc<MinimalSoftwareWindow>,
    started: Instant,
}

impl Platform for Board {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.window.clone())
    }

    fn duration_since_start(&self) -> Duration {
        self.started.elapsed()
    }
}

fn main() {
    sys::link_patches();
    EspLogger::initialize_default();
    if let Err(error) = run() {
        log::error!("Moondash stopped: {error}");
        thread::sleep(Duration::from_secs(5));
        reset::restart();
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    log::info!(
        "Moondash {} for {}, running from {}",
        env!("CARGO_PKG_VERSION"),
        board::NAME,
        update::running_slot()
    );
    let start = crash::report();
    log::info!("{start}");
    log::info!(
        "camera: {} pictures/s, at most {}",
        board::CAMERA_RATES.default,
        board::CAMERA_RATES.max
    );
    let Parts {
        mut display,
        mut touch,
        mut backlight,
        modem,
    } = board::start(Peripherals::take()?)?;

    let partition = EspDefaultNvsPartition::take()?;
    let store = Store::new(partition.clone())?;
    let settings = store.load()?;
    let shared = Shared::default();

    let screen = MinimalSoftwareWindow::new(RepaintBufferType::ReusedBuffer);
    slint::platform::set_platform(Box::new(Board {
        window: screen.clone(),
        started: Instant::now(),
    }))
    .map_err(|error| error.to_string())?;
    let mut rotation = settings.rotation;
    display.rotate(rotation)?;
    touch.rotate(rotation);
    screen.set_size(screen_size(rotation));
    let window = MainWindow::new().map_err(ui_error)?;
    let commands = controller::start(
        settings.clone(),
        shared.clone(),
        Box::new(Wifi::new(modem, partition)?),
        Box::new(store),
    )?;
    let version = env!("CARGO_PKG_VERSION");
    moondash_esp_app::update::start(shared.clone(), Box::new(update::Ota), board::NAME, version)?;
    let _timer = view::attach(&window, &settings, board::CAMERA_RATES, shared, commands);
    window.show().map_err(ui_error)?;

    // SAFETY: both only concern the current task, which runs until a restart.
    unsafe {
        // Touch and drawing come before the network and camera threads.
        sys::vTaskPrioritySet(std::ptr::null_mut(), UI_PRIORITY);
        sys::esp!(sys::esp_task_wdt_add(std::ptr::null_mut()))?;
    }
    let dash = window.global::<Dash>();
    let mut light = 0;
    let mut drawn_once = false;
    let mut last_touch = Instant::now();
    // The touch that wakes the screen shouldn't press what's below it.
    let mut waking = false;
    let mut was_asleep = false;
    let mut touch_failed = false;
    let mut last_report = Instant::now();
    let mut last_info: Option<Instant> = None;
    let mut info_load = CpuLoad::default();
    let mut report_load = CpuLoad::default();
    let started = Instant::now();
    // These don't change until the next start.
    let reason = crash::reason();
    let crash = crash::last().unwrap_or_default();
    loop {
        // SAFETY: this task was added to the watchdog above.
        sys::esp!(unsafe { sys::esp_task_wdt_reset() })?;
        match touch.poll() {
            Ok(event) => {
                touch_failed = false;
                if let Some(event) = event {
                    last_touch = Instant::now();
                    waking |= dash.get_asleep();
                    let released = matches!(event, WindowEvent::PointerReleased { .. });
                    if waking {
                        waking = !released;
                        dash.set_asleep(false);
                    } else {
                        screen.dispatch_event_with_result(event).map_err(ui_error)?;
                    }
                }
            }
            Err(error) => {
                if !touch_failed {
                    log::warn!("touch controller: {error}");
                }
                touch_failed = true;
            }
        }
        slint::platform::update_timers_and_animations();
        let turned = Rotation::from_degrees(dash.get_rotation());
        let redraw = turned != rotation;
        if redraw {
            rotation = turned;
            display.rotate(rotation)?;
            touch.rotate(rotation);
            screen.set_size(screen_size(rotation));
            screen.request_redraw();
        }
        let drawn = screen.draw_if_needed(|renderer| {
            if redraw {
                // Switching forgets what is already on the screen.
                renderer.set_repaint_buffer_type(RepaintBufferType::NewBuffer);
                renderer.set_repaint_buffer_type(RepaintBufferType::ReusedBuffer);
            }
            renderer.render_by_line(&mut display);
        });
        if let Some(error) = display.take_error() {
            log::error!("display: {error}");
        }
        drawn_once |= drawn;
        // New filament also wakes the screen.
        if was_asleep && !dash.get_asleep() {
            last_touch = Instant::now();
        }
        let sleep_after = Duration::from_secs(60 * dash.get_sleep_minutes().max(0) as u64);
        if !sleep_after.is_zero() && last_touch.elapsed() >= sleep_after && !dash.get_asleep() {
            dash.set_asleep(true);
        }
        was_asleep = dash.get_asleep();
        let wanted = if drawn_once && !dash.get_asleep() {
            dash.get_brightness().clamp(1, 100) as u32
        } else {
            0
        };
        if wanted != light {
            backlight.set(wanted)?;
            light = wanted;
        }
        if window.get_page() != "dev" && !dash.get_usage_on_camera() {
            last_info = None;
            info_load = CpuLoad::default();
        } else if last_info.is_none_or(|at| at.elapsed() >= INFO_INTERVAL) {
            last_info = Some(Instant::now());
            let minutes = started.elapsed().as_secs() / 60;
            dash.set_device(DeviceInfo {
                uptime: slint::format!("{} h {:02} min", minutes / 60, minutes % 60),
                board: board::NAME.into(),
                started: reason.as_str().into(),
                crash: crash.as_str().into(),
                cpu: ModelRc::new(VecModel::from(info_load.sample().to_vec())),
                ..device_info()
            });
        }
        if last_report.elapsed() >= REPORT_INTERVAL {
            last_report = Instant::now();
            let [first, second] = report_load.sample();
            log::info!("{}; CPU {first} % / {second} %", memory());
            log::info!("{start}");
            log::info!(
                "showing {}, setup step {}, printer online: {}",
                window.get_page(),
                if window.get_setup() {
                    window.get_setup_step()
                } else {
                    0
                },
                dash.get_online()
            );
        }
        thread::sleep(IDLE_DELAY);
    }
}

fn screen_size(rotation: Rotation) -> PhysicalSize {
    let (width, height) = rotation.size(board::PANEL);
    PhysicalSize::new(width, height)
}

/// Slint's error only implements `Error` with its std feature.
fn ui_error(error: PlatformError) -> String {
    error.to_string()
}

/// How busy each core was since the last sample, from the time its idle task ran.
#[derive(Default)]
struct CpuLoad {
    last: Option<(i64, [u32; 2])>,
}

impl CpuLoad {
    /// Percent for each core; negative the first time, as there is nothing to compare.
    fn sample(&mut self) -> [i32; 2] {
        // SAFETY: these only read the clock and FreeRTOS's run time counters, which
        // count microseconds of the esp_timer.
        let (now, idle) = unsafe {
            (
                sys::esp_timer_get_time(),
                [0, 1].map(|core| sys::ulTaskGetIdleRunTimeCounterForCore(core) as u32),
            )
        };
        let load = match self.last {
            Some((then, before)) if now > then => {
                let elapsed = (now - then) as f64;
                [0, 1].map(|core| {
                    let idle = f64::from(idle[core].wrapping_sub(before[core]));
                    ((1.0 - idle / elapsed) * 100.0).round().clamp(0.0, 100.0) as i32
                })
            }
            _ => [-1, -1],
        };
        self.last = Some((now, idle));
        load
    }
}

/// Memory in kilobytes, for the developer page.
fn device_info() -> DeviceInfo {
    let (ram_free, ram_total, ram_lowest, ram_largest, psram_free, psram_total, stack) = read_memory();
    DeviceInfo {
        shown: true,
        ram_used: kb(ram_total - ram_free),
        ram_total: kb(ram_total),
        ram_lowest: kb(ram_lowest),
        ram_largest: kb(ram_largest),
        psram_used: kb(psram_total - psram_free),
        psram_total: kb(psram_total),
        stack_free: kb(stack as usize),
        ..Default::default()
    }
}

fn kb(bytes: usize) -> i32 {
    (bytes / 1024) as i32
}

fn read_memory() -> (usize, usize, usize, usize, usize, usize, u32) {
    // SAFETY: these only read counters of the allocator and the current task.
    unsafe {
        (
            sys::heap_caps_get_free_size(sys::MALLOC_CAP_INTERNAL),
            sys::heap_caps_get_total_size(sys::MALLOC_CAP_INTERNAL),
            sys::heap_caps_get_minimum_free_size(sys::MALLOC_CAP_INTERNAL),
            sys::heap_caps_get_largest_free_block(sys::MALLOC_CAP_INTERNAL),
            sys::heap_caps_get_free_size(sys::MALLOC_CAP_SPIRAM),
            sys::heap_caps_get_total_size(sys::MALLOC_CAP_SPIRAM),
            sys::uxTaskGetStackHighWaterMark(std::ptr::null_mut()),
        )
    }
}

/// Free memory, in kilobytes, for the log.
fn memory() -> String {
    let (internal, _, lowest, largest, psram, _, stack) = read_memory();
    format!(
        "Free: RAM {} KB (lowest {} KB, largest block {} KB), PSRAM {} KB, UI stack {} KB",
        kb(internal),
        kb(lowest),
        kb(largest),
        kb(psram),
        stack / 1024
    )
}
