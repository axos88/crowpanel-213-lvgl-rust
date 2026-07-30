//! Elecrow CrowPanel ESP32-S3 2.13" e-paper board — Rust (esp-idf) firmware.
//!
//! - Blinks the power LED (IO19) and logs every on-board input
//!   (MENU/EXIT/dial UP/DOWN/OK/BOOT) + a PING/PONG heartbeat over UART0.
//! - Drives the JD79661 e-paper panel via LVGL (hardware SPI2 + DMA): LVGL logo,
//!   a big value gauge, a checkbox per button, the web counter, refresh rate,
//!   and the IP address — refreshed with the flash-free differential waveform.
//! - Brings up Wi-Fi + an HTTP counter endpoint in a background thread, so the
//!   display comes up immediately and the IP fills in once connected.
//!
//! Inputs are active-low with an internal pull-up (pressed reads low).

mod epd;
mod logo;
mod ui;

use anyhow::Result;
use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::hal::delay::FreeRtos;
use esp_idf_svc::hal::gpio::{AnyIOPin, IOPin, Input, InputPin, OutputPin, PinDriver, Pull};
use esp_idf_svc::hal::modem::Modem;
use esp_idf_svc::hal::peripherals::Peripherals;
use esp_idf_svc::handle::RawHandle;
use esp_idf_svc::http::server::{Configuration as HttpServerConfig, EspHttpServer};
use esp_idf_svc::http::Method;
use esp_idf_svc::io::{EspIOError, Write};
use esp_idf_svc::nvs::EspDefaultNvsPartition;
use esp_idf_svc::wifi::{AuthMethod, BlockingWifi, ClientConfiguration, Configuration, EspWifi};
use log::{info, warn};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

const POLL_MS: u32 = 20;
const LED_BLINK_MS: u128 = 250;
const HEARTBEAT_MS: u128 = 5000;
/// Minimum wall time between gauge updates. Each refresh itself blocks, so the
/// cadence is refresh-bound; keep this small.
const UI_UPDATE_MS: u128 = 50;

const WIFI_SSID: &str = "SSID";
const WIFI_PASS: &str = "PASS";

fn main() -> Result<()> {
    esp_idf_svc::sys::link_patches();
    esp_idf_svc::log::EspLogger::initialize_default();

    let peripherals = Peripherals::take()?;
    let pins = peripherals.pins;

    // --- E-paper (JD79661) over hardware SPI2 + DMA ---
    let mut display = epd::Epd::new(
        peripherals.spi2,
        pins.gpio12.downgrade_output(), // SCK
        pins.gpio11.downgrade_output(), // MOSI
        pins.gpio7.downgrade_output(),  // PWR (LCD_GND switch)
        pins.gpio10.downgrade_output(), // RES
        pins.gpio13.downgrade_output(), // DC
        pins.gpio14.downgrade_output(), // CS (driven manually)
        pins.gpio9.downgrade_input(),   // BUSY
    )?;
    // Kick off the panel discharge now; the ~300ms runs in hardware while we do
    // LVGL init + build the UI below. finish_init() (after that work) tops up
    // any remaining discharge and sends the init sequence — overlapping the
    // delay with software setup instead of blocking on it.
    display.begin_reset();

    unsafe {
        esp_idf_svc::sys::lvgl::lv_init();
    }
    info!("LVGL initialized (lv_init).");

    let sysloop = EspSystemEventLoop::take()?;
    let nvs = EspDefaultNvsPartition::take()?;

    // --- Shared state between the Wi-Fi thread and the UI loop ---
    let counter = Arc::new(AtomicU32::new(0));
    let ip_shared = Arc::new(Mutex::new(String::from("connecting...")));

    // --- Wi-Fi + HTTP in the background so the display comes up immediately ---
    {
        let counter = counter.clone();
        let ip_shared = ip_shared.clone();
        std::thread::Builder::new()
            .stack_size(20 * 1024)
            .spawn(move || {
                if let Err(e) = wifi_task(peripherals.modem, sysloop, nvs, counter, ip_shared) {
                    warn!("Wi-Fi task failed: {e:?}");
                }
            })?;
    }

    // --- Inputs + LED ---
    let mut led = PinDriver::output(pins.gpio19)?;
    let mut buttons: [(&str, PinDriver<AnyIOPin, Input>); 6] = [
        ("MENU", PinDriver::input(pins.gpio2.downgrade())?),
        ("EXIT/back", PinDriver::input(pins.gpio1.downgrade())?),
        ("DIAL_UP", PinDriver::input(pins.gpio6.downgrade())?),
        ("DIAL_DOWN", PinDriver::input(pins.gpio4.downgrade())?),
        ("DIAL_CONF", PinDriver::input(pins.gpio5.downgrade())?),
        ("BOOT", PinDriver::input(pins.gpio0.downgrade())?),
    ];
    for (_, pin) in buttons.iter_mut() {
        pin.set_pull(Pull::Up)?;
    }
    info!("Inputs ready. Heartbeat every {HEARTBEAT_MS} ms.");

    // --- Register the LVGL display, then build the widgets on this core while
    // the panel's init sequence (RES pulse + SPI commands) runs on another core.
    // They touch disjoint hardware — LVGL/RAM vs the EPD's SPI+GPIO — so they're
    // safe to run concurrently; no flush happens until the loop below. The
    // pointer is laundered through usize to move it into the scoped thread; the
    // main thread provably does not touch `display` inside the scope. ---
    unsafe { ui::register(&mut display as *mut epd::Epd) };
    let display_addr = &mut display as *mut epd::Epd as usize;
    let mut panel_ok = false;
    let ui = std::thread::scope(|s| {
        let init = std::thread::Builder::new()
            .stack_size(8 * 1024)
            .spawn_scoped(s, move || {
                let d = unsafe { &mut *(display_addr as *mut epd::Epd) };
                d.finish_init()
            })
            .expect("spawn panel init");
        let ui = unsafe { ui::build() };
        panel_ok = init.join().unwrap_or(false);
        ui
    });
    info!("LVGL UI created.");
    if panel_ok {
        info!("E-paper: panel responded — driving it (first refresh full/GC).");
    } else {
        info!("E-paper: panel not responding (BUSY stuck high) — skipping display.");
    }

    let mut prev = [true; 6];
    let mut led_timer = Instant::now();
    let mut hb_timer = Instant::now();
    let mut ui_timer = Instant::now();
    let ui_start = Instant::now();
    let mut ping = true;
    let mut frame: u32 = 0;
    let mut last_ip = String::new();
    // Timestamps of recent UI refreshes, for a trailing-60s frames-per-minute.
    let mut refresh_times: VecDeque<Instant> = VecDeque::new();

    loop {
        // Push any pending button-state changes to the checkboxes first so a
        // press that lands between refreshes is reflected on the next one.
        for (i, (name, pin)) in buttons.iter().enumerate() {
            let high = pin.is_high();
            if prev[i] && !high {
                info!("INPUT {name:<10} PRESSED");
                ui.set_button(i, true);
            } else if !prev[i] && high {
                info!("INPUT {name:<10} released");
                ui.set_button(i, false);
            }
            prev[i] = high;
        }

        if panel_ok {
            if ui_timer.elapsed().as_millis() >= UI_UPDATE_MS {
                frame += 1;
                // Time-based triangle sweep: min->max in 15 s, frame-independent.
                let t = ui_start.elapsed().as_millis() as f64;
                let phase = (t % 30_000.0) / 15_000.0; // 0..2
                let tri = if phase <= 1.0 { phase } else { 2.0 - phase };
                let v = (tri * 100.0).round() as i32;
                ui.set_gauge(v);
                ui.set_bar(v);

                // Update the IP label only when it actually changes.
                let ip = ip_shared.lock().unwrap().clone();
                if ip != last_ip {
                    ui.set_ip(&ip);
                    last_ip = ip;
                }

                // Frames-per-minute as a rate over the trailing 60 s window, so
                // it reads correctly from the 2nd frame instead of ramping up.
                let now = Instant::now();
                while refresh_times
                    .front()
                    .is_some_and(|t| now.duration_since(*t).as_secs() >= 60)
                {
                    refresh_times.pop_front();
                }
                let fpm = match refresh_times.front() {
                    Some(&first) if refresh_times.len() >= 2 => {
                        let span = now.duration_since(first).as_secs_f64();
                        if span > 0.0 {
                            (((refresh_times.len() - 1) as f64 / span) * 60.0).round() as usize
                        } else {
                            0
                        }
                    }
                    _ => 0,
                };
                let cnt = counter.load(Ordering::SeqCst);
                ui.set_stats(cnt, fpm);
 
                let clean = frame != 1;
                ui::set_fast(clean); // fast=clean => flash-free multi-pass DU
                let t0 = Instant::now();
                ui::tick_and_handle(UI_UPDATE_MS as u32);
                refresh_times.push_back(Instant::now());
                let dt = t0.elapsed().as_millis();
                info!(
                    "UI frame {frame}: {} refresh took {dt} ms (cnt={cnt} fpm={fpm})",
                    if clean { "clean/DU" } else { "full/GC base" }
                );
                ui_timer = Instant::now();
            }
        }

        if led_timer.elapsed().as_millis() >= LED_BLINK_MS {
            led.toggle()?;
            led_timer = Instant::now();
        }

        if hb_timer.elapsed().as_millis() >= HEARTBEAT_MS {
            info!("HEARTBEAT {}", if ping { "PING" } else { "PONG" });
            ping = !ping;
            hb_timer = Instant::now();
        }

        FreeRtos::delay_ms(POLL_MS);
    }
}

/// Background Wi-Fi bring-up: scan, connect, publish the IP, then serve the
/// HTTP counter endpoint. Loops forever to keep Wi-Fi + the server alive.
fn wifi_task(
    modem: Modem,
    sysloop: EspSystemEventLoop,
    nvs: EspDefaultNvsPartition,
    counter: Arc<AtomicU32>,
    ip_shared: Arc<Mutex<String>>,
) -> Result<()> {
    let mut wifi = BlockingWifi::wrap(EspWifi::new(modem, sysloop.clone(), Some(nvs))?, sysloop)?;
    wifi.set_configuration(&Configuration::Client(ClientConfiguration::default()))?;
    wifi.start()?;
    info!("Wi-Fi started (STA). Scanning...");

    let aps = wifi.scan()?;
    info!("Scan found {} access point(s).", aps.len());

    if let Some(ap) = aps.iter().find(|a| a.ssid.as_str() == WIFI_SSID) {
        info!("Target '{WIFI_SSID}' found (ch {}). Connecting...", ap.channel);
        wifi.set_configuration(&Configuration::Client(ClientConfiguration {
            ssid: WIFI_SSID.try_into().expect("SSID too long"),
            password: WIFI_PASS.try_into().expect("password too long"),
            auth_method: AuthMethod::WPA2Personal,
            channel: Some(ap.channel),
            ..Default::default()
        }))?;
        wifi.connect()?;
        wifi.wait_netif_up()?;

        // Disable Wi-Fi power save (modem sleep) for snappy networking.
        esp_idf_svc::sys::esp!(unsafe {
            esp_idf_svc::sys::esp_wifi_set_ps(esp_idf_svc::sys::wifi_ps_type_t_WIFI_PS_NONE)
        })?;

        let ip = wifi.wifi().sta_netif().get_ip_info()?.ip.to_string();
        info!("Wi-Fi CONNECTED — IP: {ip}");
        *ip_shared.lock().unwrap() = ip;
    } else {
        warn!("Target SSID '{WIFI_SSID}' not found in scan; staying disconnected.");
        *ip_shared.lock().unwrap() = String::from("no wifi");
    }

    // --- HTTP server: GET /counter -> incrementing JSON counter ---
    let mut http_server = EspHttpServer::new(&HttpServerConfig::default())?;
    http_server.fn_handler("/counter", Method::Get, move |mut request| {
        // Disable Nagle so the tiny response isn't held ~40 ms by delayed-ACK.
        let fd = unsafe { esp_idf_svc::sys::httpd_req_to_sockfd(request.connection().handle()) };
        let one: core::ffi::c_int = 1;
        unsafe {
            esp_idf_svc::sys::lwip_setsockopt(
                fd,
                esp_idf_svc::sys::IPPROTO_TCP as i32,
                esp_idf_svc::sys::TCP_NODELAY as i32,
                &one as *const _ as *const core::ffi::c_void,
                core::mem::size_of::<core::ffi::c_int>() as u32,
            );
        }
        let n = counter.fetch_add(1, Ordering::SeqCst) + 1;
        info!("HTTP GET /counter -> counter = {n}");
        let body = format!("{{\"counter\":{n}}}\n");
        let len = body.len().to_string();
        let headers = [
            ("Content-Type", "application/json"),
            ("Content-Length", len.as_str()),
        ];
        request
            .into_response(200, Some("OK"), &headers)?
            .write_all(body.as_bytes())?;
        Ok::<(), EspIOError>(())
    })?;
    info!("HTTP server up: GET http://<ip>/counter");

    // Keep Wi-Fi + the HTTP server alive for the life of the program.
    loop {
        FreeRtos::delay_ms(1000);
    }
}
