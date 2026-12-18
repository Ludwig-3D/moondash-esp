# Moondash ESP

A small [Moondash](https://github.com/Ludwig-3D/moondash) for ESP32 boards with a
touchscreen. So far it runs on the WT32-SC01 Plus, an ESP32-S3 board with a 3.5"
480×320 screen; [others can be added](#other-boards). It connects to
[Moonraker](https://github.com/Arksine/moonraker) over Wi-Fi, so the printer's
computer needs no display of its own.

This is an early test version. It has these pages:

- **Home:** the camera, print progress with pause and cancel, and an action bar with a
  shortcut of your choice, nozzle, bed, speed and the AFC lanes.
- **Filament:** AFC units and lanes, with loading, unloading, ejecting, Infinite Spool,
  and the material, color and weight of each lane. Only shown if the printer has AFC.
- **Print files:** the files on the printer as cards with their pictures, by folder,
  newest first or by name; tapping one shows its print time and filament and starts it.
- **Tune:** fans, flow, speed, pressure advance and acceleration.
- **Settings:** language, Wi-Fi, printer, the shortcut, brightness, when the screen turns
  off, and its orientation (0°, 90°, 180° or 270°). A reset starts the setup again.
- **Developer:** simulates a print, AFC units, a Klipper error or a lost connection to try
  the interface; meanwhile nothing is sent to the printer. Also shows free memory and the
  last crash.

The setup on the screen has three steps:

1. **Language:** English or German.
2. **Wi-Fi:** pick a network from the list, or enter a hidden one.
3. **Printer:** pick a Moonraker server found on the network, or enter its address.
   The search asks port 7125 of every address that shares the first three numbers
   with the board's own; printers elsewhere have to be entered.

The board's DHCP hostname is `moondash-esp-<MAC>`, where `<MAC>` is its station
MAC rendered as 12 uppercase hexadecimal digits.

| Folder | Contents |
| --- | --- |
| `app` | The Slint interface and Moonraker client, independent of the hardware |
| `firmware` | Display, touch, Wi-Fi and storage for the boards |
| `simulator` | The same interface in a desktop window |

## Try it on a computer

```sh
cargo run -p moondash-esp-simulator -- 192.168.1.50
```

The address is the one of your Moonraker; leave it out to go through the setup with
made-up Wi-Fi networks and a real printer search. To render the screens to PNG files
instead, run `cargo run -p moondash-esp-app --example screenshots -- <folder>`.

To translate the interface, add a catalog to `app/src/locales` and list it in
`app/src/locale.rs`.

## Build and flash the firmware

Install the ESP Rust toolchain once:

```sh
sudo apt install python3-venv
cargo install --locked espup espflash ldproxy
espup install --targets esp32s3
```

Then connect a WT32-SC01 Plus over USB-C:

```sh
. ~/export-esp.sh
cd firmware
cargo run --release
```

The first build downloads ESP-IDF into `firmware/.embuild`. Flashing replaces the
firmware that is on the board. To be able to go back, save it first:

```sh
espflash read-flash 0 0x1000000 sc01-plus-backup.bin
```

If the board isn't found, hold BOOT while connecting it.

## Updates

The board looks for a newer release of this repository half a minute after starting
and every six hours, and asks to install it; Settings shows the state and can look
right away. It downloads `moondash-esp-<board>.bin` from the latest release into the
other app slot and restarts. Nothing is installed during a print.

To release, set `version` in the three `Cargo.toml` files and publish a GitHub release
with a matching tag, such as `v0.0.2`: the release workflow builds each board's image
and attaches it. The board can only see releases of a public repository. Every commit
is checked by the CI workflow, which builds each board's firmware image. Download the
image from the workflow run's Artifacts section.
The self-hosted Actions runner must be version 2.327.1 or newer for the Node 24 actions.

USB flashing clears the choice of app slot (`--erase-parts otadata`), so the flashed
firmware runs even after an update ran from the other slot.

## Other boards

A board needs an ESP32 with Wi-Fi and PSRAM, and a touchscreen of about 320×480 pixels
or more. Everything specific to one is in a file in `firmware/src/board` and a folder in
`firmware/boards`; `firmware/src/board/mod.rs` explains how to add your own. There are
drivers for panels with the usual MIPI commands (such as ST7796) on a parallel bus and
for FT6x36 touch controllers.

## Notes

- A bare Moonraker address uses port 7125. HTTPS isn't supported.
- Moonraker has to accept the board: add its network to `trusted_clients` in
  `moonraker.conf` if it doesn't already cover it.
- The camera needs JPEG pictures over plain HTTP. Progressive JPEGs and WebRTC-only
  cameras don't work.
- The ESP32-S3 only supports 2.4 GHz Wi-Fi.
- The Wi-Fi password is stored unencrypted in the board's flash.

## License

The source code is available under the MIT License. Firmware binaries include Slint
under its GPLv3 option and are distributed under GPLv3.
