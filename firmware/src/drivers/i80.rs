//! An 8 or 16 bit parallel (Intel 8080) bus to a panel.

use esp_idf_svc::sys::{self, EspError, esp};
use std::ptr;

pub struct Pins<const BITS: usize> {
    pub data: [i32; BITS],
    pub write: i32,
    /// Tells commands from data; also called DC or RS.
    pub command: i32,
    /// -1 if the panel is always selected.
    pub select: i32,
}

/// Opens the bus for the rest of the program. `longest` is the panel's longer side.
pub fn open<const BITS: usize>(
    pins: &Pins<BITS>,
    clock_hz: u32,
    longest: usize,
) -> Result<sys::esp_lcd_panel_io_handle_t, EspError> {
    let mut data_pins = [-1; sys::SOC_LCD_I80_BUS_WIDTH as usize];
    data_pins[..BITS].copy_from_slice(&pins.data);
    let bus_config = sys::esp_lcd_i80_bus_config_t {
        dc_gpio_num: pins.command,
        wr_gpio_num: pins.write,
        clk_src: sys::soc_periph_lcd_clk_src_t_LCD_CLK_SRC_DEFAULT,
        data_gpio_nums: data_pins,
        bus_width: BITS,
        max_transfer_bytes: longest * size_of::<u16>(),
        ..Default::default()
    };
    let mut bus = ptr::null_mut();
    // SAFETY: the configuration outlives the call, which fills in `bus`.
    esp!(unsafe { sys::esp_lcd_new_i80_bus(&bus_config, &mut bus) })?;

    let mut io_config = sys::esp_lcd_panel_io_i80_config_t {
        cs_gpio_num: pins.select,
        pclk_hz: clock_hz,
        trans_queue_depth: 2,
        lcd_cmd_bits: 8,
        lcd_param_bits: 8,
        ..Default::default()
    };
    io_config.dc_levels.set_dc_data_level(1);
    // Pixels are little-endian in memory, the panel expects the high byte first.
    io_config.flags.set_swap_color_bytes(1);
    let mut io = ptr::null_mut();
    // SAFETY: `bus` was just created and stays alive for as long as the program runs.
    esp!(unsafe { sys::esp_lcd_new_panel_io_i80(bus, &io_config, &mut io) })?;
    Ok(io)
}
