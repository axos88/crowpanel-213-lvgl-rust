//! HTTP server: waits for the TCP/IP stack, binds the listening socket, and
//! installs the route handlers (each route lives in its own submodule, e.g.
//! [`counter`]).
//!
//! Independent of Wi-Fi association — it only needs the TCP/IP stack (brought up
//! as a side effect of Wi-Fi init, seen via the Wi-Fi status leaving
//! `Uninitialized`). It runs on a short-lived thread, waits for the stack, binds,
//! then leaks the server so it serves for the life of the program on httpd's own
//! worker thread.

mod counter;
mod no_nagle;

use crate::model::Model;
use crate::wifi::status::Status;
use anyhow::Result;
use esp_idf_svc::hal::delay::FreeRtos;
use esp_idf_svc::http::server::{Configuration, EspHttpServer};
use log::{info, warn};
use std::sync::{Arc, Mutex};

/// Back-off between stack-readiness checks / bind attempts.
const BIND_RETRY_MS: u32 = 500;

/// Bring the HTTP server up in the background on a short-lived thread.
///
/// The thread only exists so the (blocking) wait-for-stack and bind run in
/// parallel with display/UI init. Once up, the server is leaked so it lives for
/// the whole program without a thread to own it — `EspHttpServer` runs its own
/// internal httpd worker thread, so ours has nothing left to do and exits,
/// freeing its stack.
pub fn start(model: Arc<Model>) -> Result<()> {
    std::thread::Builder::new()
        .stack_size(8 * 1024)
        .spawn(move || {
            wait_for_stack(&model.wifi);
            let mut server = bind();
            register_routes(&mut server, model).expect("register HTTP routes");
            info!("HTTP server up: GET http://<ip>/counter");
            Box::leak(Box::new(server));
        })?;
    Ok(())
}

/// Block until the TCP/IP stack is up (Wi-Fi init has left `Uninitialized`),
/// because `httpd_start` asserts if it isn't. Kept separate from [`bind`] so
/// binding stays purely about binding.
fn wait_for_stack(wifi: &Mutex<Status>) {
    while *wifi.lock().unwrap() == Status::Uninitialized {
        FreeRtos::delay_ms(BIND_RETRY_MS);
    }
}

/// Bind the listening server (`httpd_start`), retrying on any transient error.
/// Only opens the socket — request handlers are installed by [`register_routes`].
fn bind() -> EspHttpServer<'static> {
    loop {
        match EspHttpServer::new(&Configuration::default()) {
            Ok(server) => return server,
            Err(e) => {
                warn!("HTTP: bind failed ({e:?}); retrying");
                FreeRtos::delay_ms(BIND_RETRY_MS);
            }
        }
    }
}

/// Install all route handlers on an already-bound server.
fn register_routes(server: &mut EspHttpServer<'static>, model: Arc<Model>) -> Result<()> {
    counter::register(server, model)
}
