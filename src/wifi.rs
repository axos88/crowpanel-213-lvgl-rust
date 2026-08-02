//! Background Wi-Fi task: bring the radio up, keep the link up (reconnecting if
//! it drops), and expose the connection status for the UI.
//!
//! Runs on its own thread so the display comes up without waiting on the
//! network. One-time connection setup ([`connect`]) is split from the ongoing
//! status polling ([`supervise`]). The status is published into an
//! `Arc<Mutex<Status>>` (owned by the `Model`, cloned in here); its
//! `Uninitialized` value doubles as the TCP/IP-stack-ready signal the HTTP task
//! waits on.

pub mod status;

use crate::secrets::{WIFI_PASS, WIFI_SSID};
use anyhow::Result;
use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::hal::delay::FreeRtos;
use esp_idf_svc::hal::modem::Modem;
use esp_idf_svc::nvs::EspDefaultNvsPartition;
use esp_idf_svc::wifi::{AuthMethod, BlockingWifi, ClientConfiguration, Configuration, EspWifi};
use log::{info, warn};
use status::Status;
use std::sync::{Arc, Mutex};

/// How often to re-check the assigned IP while connected (catches DHCP changes).
const IP_POLL_MS: u32 = 5000;
/// Back-off between failed (re)connection attempts.
const RETRY_MS: u32 = 2000;

/// Spawn the background Wi-Fi task: set the connection up, then supervise it.
/// `status` is the shared cell (a clone from the `Model`) this task publishes to.
pub fn spawn(
    modem: Modem,
    sysloop: EspSystemEventLoop,
    nvs: EspDefaultNvsPartition,
    status: Arc<Mutex<Status>>,
) -> Result<()> {
    std::thread::Builder::new()
        .stack_size(20 * 1024)
        .spawn(move || match connect(modem, sysloop, nvs, &status) {
            Ok(wifi) => supervise(wifi, &status),
            Err(e) => warn!("Wi-Fi setup failed: {e:?}"),
        })?;
    Ok(())
}

/// One-time setup: configure the client and bring the radio up. Returns the
/// driver ready to associate. Marks the stack ready (leaves `Uninitialized`) so
/// the HTTP task can bind.
fn connect(
    modem: Modem,
    sysloop: EspSystemEventLoop,
    nvs: EspDefaultNvsPartition,
    status: &Mutex<Status>,
) -> Result<BlockingWifi<EspWifi<'static>>> {
    let mut wifi = BlockingWifi::wrap(EspWifi::new(modem, sysloop.clone(), Some(nvs))?, sysloop)?;
    wifi.set_configuration(&Configuration::Client(ClientConfiguration {
        ssid: WIFI_SSID.try_into().expect("SSID too long"),
        password: WIFI_PASS.try_into().expect("password too long"),
        auth_method: AuthMethod::WPA2Personal,
        ..Default::default() // no fixed channel: connect() scans, tolerating AP moves
    }))?;
    wifi.start()?;
    // Disable modem power-save so replies aren't held for the DTIM interval.
    esp_idf_svc::sys::esp!(unsafe {
        esp_idf_svc::sys::esp_wifi_set_ps(esp_idf_svc::sys::wifi_ps_type_t_WIFI_PS_NONE)
    })?;
    // The TCP/IP stack is now initialized — leave Uninitialized so the HTTP task
    // (which waits on it) can bind.
    *status.lock().unwrap() = Status::Connecting;
    Ok(wifi)
}

/// Supervise the link forever on this thread: (re)connect when it's down, and
/// keep the published IP in sync with DHCP while it's up.
fn supervise(mut wifi: BlockingWifi<EspWifi<'static>>, status: &Mutex<Status>) -> ! {
    loop {
        if wifi.is_connected().unwrap_or(false) {
            publish_ip(&wifi, status);
            FreeRtos::delay_ms(IP_POLL_MS);
        } else {
            *status.lock().unwrap() = Status::Connecting;
            match associate(&mut wifi) {
                Ok(()) => {
                    publish_ip(&wifi, status);
                    info!("Wi-Fi connected — IP: {}", *status.lock().unwrap());
                }
                Err(e) => {
                    warn!("Wi-Fi: (re)connect failed ({e:?}); retrying");
                    *status.lock().unwrap() = Status::Offline;
                    FreeRtos::delay_ms(RETRY_MS);
                }
            }
        }
    }
}

/// Associate with the AP and wait for the netif to come up (DHCP).
fn associate(wifi: &mut BlockingWifi<EspWifi<'static>>) -> Result<()> {
    wifi.connect()?;
    wifi.wait_netif_up()?;
    Ok(())
}

/// Read the current netif IP and publish it as the status.
fn publish_ip(wifi: &BlockingWifi<EspWifi<'static>>, status: &Mutex<Status>) {
    if let Ok(info) = wifi.wifi().sta_netif().get_ip_info() {
        *status.lock().unwrap() = Status::Connected(info.ip);
    }
}
