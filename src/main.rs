//! Elecrow CrowPanel ESP32-S3 2.13" e-paper firmware.
//!
//! Drives the JD79661 panel via LVGL (hardware SPI2 + DMA): an LVGL logo, a
//! value gauge, one checkbox per on-board button, the web counter, the refresh
//! rate, and the IP address. Wi-Fi + an HTTP counter endpoint run on background
//! threads so the display comes up immediately. `main` only wires up hardware
//! and hands off to the `ui` module.

mod app;
mod blink;
mod config;
mod epd;
mod http;
mod logo;
mod model;
mod secrets;
mod task_handle;
mod ui;
mod wifi;

use anyhow::Result;
use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::hal::gpio::{IOPin, InputPin, OutputPin, PinDriver};
use esp_idf_svc::hal::peripherals::Peripherals;
use esp_idf_svc::nvs::EspDefaultNvsPartition;
use std::sync::Arc;

fn main() -> Result<()> {
    esp_idf_svc::sys::link_patches();
    esp_idf_svc::log::EspLogger::initialize_default();

    let peripherals = Peripherals::take()?;
    let pins = peripherals.pins;

    // E-paper over hardware SPI2 + DMA.
    let display = epd::Epd::new(
        peripherals.spi2,
        pins.gpio12.downgrade_output(), // SCK
        pins.gpio11.downgrade_output(), // MOSI
        pins.gpio7.downgrade_output(),  // PWR (LCD_GND switch)
        pins.gpio10.downgrade_output(), // RES
        pins.gpio13.downgrade_output(), // DC
        pins.gpio14.downgrade_output(), // CS (driven manually)
        pins.gpio9.downgrade_input(),   // BUSY
    )?;

    let model = Arc::new(model::Model::default());

    // Consumer: the render thread brings the panel up (on its own thread, so all
    // LVGL stays there) and draws the shared `Model`. Started first so the panel's
    // ~300 ms discharge overlaps the service spawns below.
    ui::init(display, model.clone());

    // Wi-Fi supervisor and HTTP server on their own threads (independent of each
    // other), so the display doesn't wait on the network. Wi-Fi only gets a
    // handle to the status field it publishes, not the whole `Model`.
    wifi::spawn(
        peripherals.modem,
        EspSystemEventLoop::take()?,
        EspDefaultNvsPartition::take()?,
        model.wifi.clone(),
    )?;
    http::start(model.clone())?;

    // Power-LED heartbeat on its own thread, so the blocking panel refresh in
    // the render loop can't stretch its period.
    let led = PinDriver::output(pins.gpio19.downgrade())?;
    std::thread::Builder::new()
        .stack_size(3072)
        .spawn(move || blink::run(led))?;

    // Interrupt-driven buttons: each GPIO is paired with its identity explicitly.
    // The button owns its pin + ISR for the whole program (leaked), feeding the LVGL
    // indev; the UI reads presses through that, not any handle here.
    use ui::ButtonId;
    ui::button(ButtonId::Menu, pins.gpio2)?;
    ui::button(ButtonId::Exit, pins.gpio1)?;
    ui::button(ButtonId::Up, pins.gpio6)?;
    ui::button(ButtonId::Down, pins.gpio4)?;
    ui::button(ButtonId::Ok, pins.gpio5)?;
    ui::button(ButtonId::Boot, pins.gpio0)?;

    // Producer: this thread sweeps the gauge into the `Model`. Never returns.
    app::run(model)
}
