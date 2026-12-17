# Moondash SC01 Plus

A small [Moondash](https://github.com/Ludwig-3D/moondash) for the WT32-SC01 Plus,
an ESP32-S3 board with a 3.5" 480×320 touchscreen. It connects to
[Moonraker](https://github.com/Arksine/moonraker) over Wi-Fi, so the printer's
computer needs no display of its own.

This is an early test version. It has these pages:

- **Home:** the camera, print progress with pause and cancel, and an action bar with up
  to two macros of your choice, nozzle, bed, speed and the AFC lanes.
- **Filament:** AFC units and lanes, with loading, unloading and ejecting. Only shown
  if the printer has AFC.
- **Tune:** fans, flow, speed, pressure advance and acceleration.
- **Settings:** language, Wi-Fi, printer, macros for the action bar,
  brightness and when the screen turns off. A reset starts the setup again.

The setup on the screen has three steps:

1. **Language:** English or German.
2. **Wi-Fi:** pick a network from the list, or enter a hidden one.
3. **Printer:** pick a Moonraker server found on the network, or enter its address.
   The search asks port 7125 of every address that shares the first three numbers
   with the board's own; printers elsewhere have to be entered.

| Folder | Contents |
| --- | --- |
| `app` | The Slint interface and Moonraker client, independent of the hardware |
| `firmware` | Display, touch, Wi-Fi and storage for the board |
| `simulator` | The same interface in a desktop window |

## Try it on a computer

```sh
cargo run -p moondash-sc01-simulator -- 192.168.1.50
```

The address is the one of your Moonraker; leave it out to go through the setup with
made-up Wi-Fi networks and a real printer search. To render the screens to PNG files
instead, run `cargo run -p moondash-sc01-app --example screenshots -- <folder>`.

To translate the interface, add a catalog to `app/src/locales` and list it in
`app/src/locale.rs`.

## Build and flash the firmware

Install the ESP Rust toolchain once:

```sh
cargo install --locked espup espflash ldproxy
espup install --targets esp32s3
```

Then connect the board over USB-C:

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
