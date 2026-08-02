//! `GET /counter` — returns an incrementing JSON counter.

use super::no_nagle;
use crate::model::Model;
use anyhow::Result;
use esp_idf_svc::http::server::{fn_handler, EspHttpConnection, EspHttpServer, Request};
use esp_idf_svc::http::Method;
use esp_idf_svc::io::{EspIOError, Write};
use std::sync::atomic::Ordering;
use std::sync::Arc;

/// Install the `/counter` route, wrapping its handler in the [`no_nagle`]
/// middleware.
pub fn register(server: &mut EspHttpServer<'static>, model: Arc<Model>) -> Result<()> {
    let handler = no_nagle::wrap(fn_handler(move |req| handle(req, &model)));
    server.handler("/counter", Method::Get, handler)?;
    Ok(())
}

/// Handle one `GET /counter`: bump the counter and reply with the JSON body.
fn handle(req: Request<&mut EspHttpConnection>, model: &Model) -> Result<(), EspIOError> {
    let n = model.counter.fetch_add(1, Ordering::SeqCst) + 1;
    let body = format!("{{\"counter\":{n}}}\n");
    let len = body.len().to_string();
    let headers = [
        ("Content-Type", "application/json"),
        ("Content-Length", len.as_str()),
    ];
    req.into_response(200, Some("OK"), &headers)?
        .write_all(body.as_bytes())?;
    Ok(())
}
