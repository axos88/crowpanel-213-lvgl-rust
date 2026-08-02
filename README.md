# Rust + ESP-IDF + LVGL on the CrowPanel 2.13" e-paper

![The firmware running on the CrowPanel 2.13" e-paper](banner.jpg)

A complete, working **getting-started project** for driving the Elecrow
**CrowPanel ESP32-S3 2.13" e-paper** display in **Rust**, using **ESP-IDF**
(`esp-idf-svc`) and **LVGL 9**. Build it, flash it, and use it as a base for your
own e-paper UI.

It wires up a real UI and connectivity end to end, so you can see how the pieces
fit together:

- an LVGL logo, an arc gauge, a progress bar, and one checkbox per on-board
  button (press a button → its checkbox toggles);
- the refresh rate (FPM), the Wi-Fi IP/status, and a web hit counter;
- Wi-Fi and an HTTP `GET /counter` endpoint on background threads, so the
  display comes up immediately while the network connects;
- a tuned differential (DU) e-paper waveform for flash-free, ~fast updates.

**▶ [Watch the demo](https://www.youtube.com/shorts/GW3nvlx7MhY)** — the gauge
sweeping and buttons toggling their checkboxes, live on the panel.

## The hardware

Elecrow **CrowPanel ESP32-S3 2.13" e-paper** (JD79661 controller, 122×250,
black/white, SPI). Where to buy:

- [Amazon](https://www.amazon.com/ELECROW-CrowPanel-Compatible-Resolution-Interface/dp/B0FX4PZZMQ)
- [AliExpress](https://www.aliexpress.com/i/1005007963649260.html)
- [eBay](https://www.ebay.com/itm/127802803389)
- [Elecrow (official)](https://www.elecrow.com/crowpanel-esp32-2-13-e-paper-hmi-display-with-122-250-resolution-black-white-color-driven-by-spi-interface.html)

Board docs: [Elecrow wiki](https://www.elecrow.com/wiki/CrowPanel_ESP32_E-Paper_HMI_2.13-inch_Display.html).

Pins used by this firmware:

- E-paper (SPI2): SCK `GPIO12`, MOSI `GPIO11`, PWR `GPIO7`, RES `GPIO10`,
  DC `GPIO13`, CS `GPIO14`, BUSY `GPIO9`.
- Buttons: MENU `GPIO2`, EXIT `GPIO1`, UP `GPIO6`, DOWN `GPIO4`, OK `GPIO5`,
  BOOT `GPIO0`. Power LED `GPIO19`.

## Prerequisites

You need the Rust **`esp` toolchain** (Xtensa LX7 codegen) — mainline Rust can't
target the ESP32-S3.

- Install [`espup`](https://github.com/esp-rs/espup), then:
  `espup install --targets esp32s3`.
- `source ~/export-esp.sh` before every build (sets `LIBCLANG_PATH` and puts the
  Xtensa GCC on `PATH`).
- Install [`espflash`](https://github.com/esp-rs/espflash) for flashing.

The first `cargo build` compiles all of ESP-IDF (~15 min); it's cached after.

Prefer not to install any of that? See [Build & flash with Docker](#build--flash-with-docker).

## Wi-Fi credentials

Credentials are **not** committed. Copy the example and fill it in:

```sh
cp src/secrets.rs.example src/secrets.rs
$EDITOR src/secrets.rs        # set WIFI_SSID / WIFI_PASS
```

`src/secrets.rs` is gitignored.

## Build & flash

```sh
source ~/export-esp.sh
cargo build                              # or: cargo build --release
espflash flash --baud 921600 --port /dev/ttyUSB0 \
    target/xtensa-esp32s3-espidf/debug/esp-rs-app --monitor
```

## Build & flash with Docker

No local esp toolchain required — build in a container and get the ELF on the
host:

```sh
./docker-build.sh                        # builds the image, writes ./esp-rs-app
```

Flash the extracted ELF from the host:

```sh
espflash flash --port /dev/ttyUSB0 esp-rs-app --monitor
```

…or flash straight from the container — `espflash` is in the image; pass the
serial device through, as root so it can open it:

```sh
docker run --rm --user root --device=/dev/ttyUSB0 crowpanel-fw \
    espflash flash --port /dev/ttyUSB0 \
    target/xtensa-esp32s3-espidf/release/esp-rs-app --monitor
```

The container build uses your local `src/secrets.rs` if present, otherwise the
example placeholders.

## Project layout (a tour)

A good reading order if you're learning the stack:

```
src/
  main.rs            wiring: peripherals + threads, hands off to ui::init + app::run
  config.rs          all tunables (geometry, timing, waveform, SPI)
  model.rs           Model — the shared state (counter, wifi status, gauge)
  app.rs             producer loop (sweeps the gauge into the Model)
  epd.rs             JD79661 driver (generic over geometry, interrupt-driven BUSY)
    epd/waveform.rs  GC / DU waveform LUTs
  ui.rs              UI thread bring-up (init) + Panel type
    ui/display.rs    LVGL <-> panel bridge (I1 flush, framebuffer)
    ui/view.rs       View — widget handles + model->screen update
    ui/build.rs      builds the widget tree
    ui/render.rs     the draw loop (consumer), paced by the panel refresh
    ui/input.rs      interrupt-driven buttons, keyed by a ButtonId enum
    ui/indev.rs      LVGL button input device (press -> checkbox click)
    ui/rate_meter.rs trailing-window refresh-rate meter
  wifi.rs            Wi-Fi supervisor thread
    wifi/status.rs   Status enum (Uninitialized / Connecting / Connected / Offline)
  http.rs            HTTP server
    http/counter.rs  GET /counter handler
    http/no_nagle.rs TCP_NODELAY middleware
  blink.rs           power-LED heartbeat
  task_handle.rs     AtomicTaskHandle (FreeRTOS task notifications)
```

## Development

Enable the committed git hooks for your clone (a `pre-push` hook runs
`cargo fmt --check`, `clippy`, and `cargo check`):

```sh
./init.sh          # sets core.hooksPath = .githooks for this repo only
```

The hooks live in `.githooks/`, so they're committed and shared. `init.sh`
touches only this repo's config. (If you prefer, you can instead point your
global `core.hooksPath` at a dispatcher that runs any repo's `.githooks/`.)

Bypass the pre-push checks for a one-off push with `SKIP_PRE_PUSH=1 git push`
(or the usual `git push --no-verify`).

CI (`.github/workflows/ci.yml`) builds the firmware and runs fmt + clippy on
every push / PR.
