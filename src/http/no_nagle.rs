//! [`NoNagle`] — HTTP middleware that disables Nagle's algorithm on the request
//! socket, so a tiny reply isn't held ~40 ms by TCP delayed-ACK (which would
//! otherwise dominate a request/response endpoint's latency).
//!
//! Compose it onto a handler with `CompositeHandler::new(NoNagle, handler)`.

use esp_idf_svc::handle::RawHandle;
use esp_idf_svc::http::server::{CompositeHandler, EspHttpConnection, Handler, Middleware};

pub struct NoNagle;

/// Wrap a handler so Nagle is disabled on its connection before it runs.
pub fn wrap<H>(handler: H) -> CompositeHandler<NoNagle, H> {
    CompositeHandler::new(NoNagle, handler)
}

impl<'a, H> Middleware<EspHttpConnection<'a>, H> for NoNagle
where
    H: Handler<EspHttpConnection<'a>>,
{
    type Error = H::Error;

    fn handle(&self, conn: &mut EspHttpConnection<'a>, handler: &H) -> Result<(), Self::Error> {
        disable_nagle(conn.handle());
        handler.handle(conn)
    }
}

/// Set `TCP_NODELAY` on the connection's socket.
fn disable_nagle(req: *mut esp_idf_svc::sys::httpd_req_t) {
    let one: core::ffi::c_int = 1;
    // SAFETY: `req` is the live request handle for the duration of the handler.
    unsafe {
        let fd = esp_idf_svc::sys::httpd_req_to_sockfd(req);
        esp_idf_svc::sys::lwip_setsockopt(
            fd,
            esp_idf_svc::sys::IPPROTO_TCP as i32,
            esp_idf_svc::sys::TCP_NODELAY as i32,
            &one as *const _ as *const core::ffi::c_void,
            core::mem::size_of::<core::ffi::c_int>() as u32,
        );
    }
}
