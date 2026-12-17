mod display;
mod store;
mod touch;
mod wifi;

use display::Display;
use esp_idf_svc::{
    hal::{
        ledc::{LedcDriver, LedcTimerDriver, config::TimerConfig},
        peripherals::Peripherals,
        reset,
        units::FromValueType,
    },
    log::EspLogger,
    nvs::EspDefaultNvsPartition,
    sys,
};
use moondash_sc01_app::{Dash, MainWindow, controller, state::Shared, view};
use slint::{
    ComponentHandle, PhysicalSize, PlatformError,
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
use touch::Touch;
use wifi::Wifi;

/// How often touch is checked while nothing moves on screen.
const IDLE_DELAY: Duration = Duration::from_millis(10);
const UI_PRIORITY: u32 = 6;
const REPORT_INTERVAL: Duration = Duration::from_secs(60);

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
    log::info!("Moondash SC01 Plus {}", env!("CARGO_PKG_VERSION"));
    let peripherals = Peripherals::take()?;
    let pins = peripherals.pins;

    // Dark until the first frame is drawn.
    let backlight_timer = LedcTimerDriver::new(
        peripherals.ledc.timer0,
        &TimerConfig::new().frequency(5.kHz().into()),
    )?;
    let mut backlight = LedcDriver::new(peripherals.ledc.channel0, &backlight_timer, pins.gpio45)?;
    backlight.set_duty(0)?;

    let mut display = Display::new()?;
    let mut touch = Touch::new(peripherals.i2c0, pins.gpio6, pins.gpio5)?;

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
    screen.set_size(PhysicalSize::new(
        display::WIDTH as u32,
        display::HEIGHT as u32,
    ));
    let window = MainWindow::new().map_err(ui_error)?;
    let commands = controller::start(
        settings.clone(),
        shared.clone(),
        Box::new(Wifi::new(peripherals.modem, partition)?),
        Box::new(store),
    )?;
    let _timer = view::attach(&window, &settings, shared, commands);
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
    let mut touch_failed = false;
    let mut last_report = Instant::now();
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
        let drawn = screen.draw_if_needed(|renderer| {
            renderer.render_by_line(&mut display);
        });
        if let Some(error) = display.take_error() {
            log::error!("display: {error}");
        }
        drawn_once |= drawn;
        let sleep_after = Duration::from_secs(60 * dash.get_sleep_minutes().max(0) as u64);
        if !sleep_after.is_zero() && last_touch.elapsed() >= sleep_after && !dash.get_asleep() {
            dash.set_asleep(true);
        }
        let wanted = if drawn_once && !dash.get_asleep() {
            dash.get_brightness().clamp(1, 100) as u32
        } else {
            0
        };
        if wanted != light {
            backlight.set_duty(backlight.get_max_duty() * wanted / 100)?;
            light = wanted;
        }
        if last_report.elapsed() >= REPORT_INTERVAL {
            last_report = Instant::now();
            report();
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

/// Slint's error only implements `Error` with its std feature.
fn ui_error(error: PlatformError) -> String {
    error.to_string()
}

fn report() {
    // SAFETY: these only read counters of the allocator and the current task.
    let (internal, lowest, largest, psram, stack) = unsafe {
        (
            sys::heap_caps_get_free_size(sys::MALLOC_CAP_INTERNAL),
            sys::heap_caps_get_minimum_free_size(sys::MALLOC_CAP_INTERNAL),
            sys::heap_caps_get_largest_free_block(sys::MALLOC_CAP_INTERNAL),
            sys::heap_caps_get_free_size(sys::MALLOC_CAP_SPIRAM),
            sys::uxTaskGetStackHighWaterMark(std::ptr::null_mut()),
        )
    };
    log::info!(
        "free: RAM {internal} (lowest {lowest}, largest block {largest}), PSRAM {psram}, UI stack {stack}"
    );
}
