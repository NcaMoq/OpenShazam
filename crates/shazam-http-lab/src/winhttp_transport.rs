#![deny(unsafe_op_in_unsafe_fn)]

use crate::{Error, HttpResponse};
use std::{
    ffi::c_void,
    io::Write,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    ptr,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Condvar, Mutex,
    },
    thread,
    time::Duration,
};
use windows::{
    core::PCWSTR,
    Win32::Networking::WinHttp::{
        WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen,
        WinHttpOpenRequest, WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData,
        WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption, WinHttpSetStatusCallback,
        WinHttpSetTimeouts, ERROR_WINHTTP_INVALID_OPTION, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
        WINHTTP_ACCESS_TYPE_NO_PROXY, WINHTTP_ADDREQ_FLAG_ADD, WINHTTP_ASYNC_RESULT,
        WINHTTP_CALLBACK_FLAG_ALL_NOTIFICATIONS, WINHTTP_CALLBACK_STATUS_DATA_AVAILABLE,
        WINHTTP_CALLBACK_STATUS_HANDLE_CLOSING, WINHTTP_CALLBACK_STATUS_HEADERS_AVAILABLE,
        WINHTTP_CALLBACK_STATUS_READ_COMPLETE, WINHTTP_CALLBACK_STATUS_REQUEST_ERROR,
        WINHTTP_CALLBACK_STATUS_SENDREQUEST_COMPLETE, WINHTTP_CONNECTION_INFO, WINHTTP_FLAG_ASYNC,
        WINHTTP_FLAG_SECURE, WINHTTP_OPTION_CONNECTION_INFO, WINHTTP_OPTION_CONTEXT_VALUE,
        WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_NEVER,
        WINHTTP_OPTION_RESOLUTION_HOSTNAME, WINHTTP_QUERY_CONTENT_TYPE, WINHTTP_QUERY_FLAG_NUMBER,
        WINHTTP_QUERY_LOCATION, WINHTTP_QUERY_STATUS_CODE,
    },
    Win32::Networking::WinSock::{AF_INET, AF_INET6, SOCKADDR_IN, SOCKADDR_IN6},
};

const ERROR_WINHTTP_NAME_NOT_RESOLVED: u32 = 12_007;
const ERROR_WINHTTP_CANNOT_CONNECT: u32 = 12_029;
const ERROR_WINHTTP_CONNECTION_ERROR: u32 = 12_030;
const ERROR_WINHTTP_HEADER_NOT_FOUND: u32 = 12_150;
const READ_BUFFER_BYTES: usize = 32 * 1024;
const MAX_LOCATION_HEADER_UNITS: usize = 8 * 1024;
const MAX_REDIRECT_BODY_BYTES: u64 = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadResponse {
    pub status: u16,
    pub location: Option<String>,
    pub content_type: Option<String>,
    pub remote_ip: Option<IpAddr>,
    pub bytes_written: u64,
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct WinHttpRecognitionTransport;

impl crate::RecognitionHttpTransport for WinHttpRecognitionTransport {
    fn post_json_cancellable(
        &self,
        endpoint: &str,
        body: &[u8],
        timeout: Duration,
        cancelled: &AtomicBool,
        on_transport_started: &mut dyn FnMut(),
    ) -> Result<HttpResponse, Error> {
        let mut response = Vec::new();
        let result = request_to_writer(
            endpoint,
            "POST",
            &[
                ("Content-Type", "application/json"),
                ("Accept", "application/json"),
                ("X-Shazam-Platform", "MAC"),
                ("X-Shazam-AppVersion", "2.11.0"),
                ("Connection", "close"),
            ],
            body,
            timeout,
            crate::MAX_RESPONSE_BYTES as u64,
            WINHTTP_ACCESS_TYPE_NO_PROXY,
            None,
            cancelled,
            on_transport_started,
            &mut response,
        )?;
        Ok(HttpResponse {
            status: result.status,
            body: response,
        })
    }
}

pub(super) fn get_config(
    endpoint: &str,
    app_version: &str,
    timeout: Duration,
    max_response_bytes: usize,
    cancelled: &AtomicBool,
) -> Result<HttpResponse, Error> {
    let mut response = Vec::new();
    let mut no_callback = || {};
    let result = request_to_writer(
        endpoint,
        "GET",
        &[
            ("Accept", "application/json"),
            ("Content-Type", "application/json"),
            ("X-Shazam-Platform", "MAC"),
            ("X-Shazam-AppVersion", app_version),
            ("Connection", "close"),
        ],
        &[],
        timeout,
        max_response_bytes as u64,
        WINHTTP_ACCESS_TYPE_NO_PROXY,
        None,
        cancelled,
        &mut no_callback,
        &mut response,
    )?;
    Ok(HttpResponse {
        status: result.status,
        body: response,
    })
}

pub(super) fn download_to_writer(
    endpoint: &str,
    writer: &mut impl Write,
    max_response_bytes: u64,
    timeout: Duration,
    cancelled: &AtomicBool,
) -> Result<DownloadResponse, Error> {
    let mut no_callback = || {};
    request_to_writer(
        endpoint,
        "GET",
        &[
            ("Accept", "application/octet-stream"),
            ("Connection", "close"),
        ],
        &[],
        timeout,
        max_response_bytes,
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
        None,
        cancelled,
        &mut no_callback,
        writer,
    )
}

pub(super) fn download_to_writer_pinned(
    endpoint: &str,
    pinned_ip: IpAddr,
    writer: &mut impl Write,
    max_response_bytes: u64,
    timeout: Duration,
    cancelled: &AtomicBool,
) -> Result<DownloadResponse, Error> {
    let mut no_callback = || {};
    let response = request_to_writer(
        endpoint,
        "GET",
        &[
            (
                "Accept",
                "image/avif,image/webp,image/apng,image/svg+xml,image/*,*/*;q=0.8",
            ),
            ("Connection", "close"),
        ],
        &[],
        timeout,
        max_response_bytes,
        WINHTTP_ACCESS_TYPE_NO_PROXY,
        Some(pinned_ip),
        cancelled,
        &mut no_callback,
        writer,
    )?;
    if response.remote_ip != Some(pinned_ip) {
        return Err(Error::BadResponse(
            "HTTPS connection did not use the pinned address".into(),
        ));
    }
    Ok(response)
}

// Keep the transport contract explicit: every argument configures the request,
// its cancellation behavior, or a caller-owned response bound.
#[allow(clippy::too_many_arguments)]
fn request_to_writer(
    endpoint: &str,
    method: &str,
    headers: &[(&str, &str)],
    body: &[u8],
    timeout: Duration,
    max_response_bytes: u64,
    access_type: windows::Win32::Networking::WinHttp::WINHTTP_ACCESS_TYPE,
    pinned_ip: Option<IpAddr>,
    cancelled: &AtomicBool,
    on_transport_started: &mut dyn FnMut(),
    writer: &mut impl Write,
) -> Result<DownloadResponse, Error> {
    if cancelled.load(Ordering::Acquire) {
        return Err(cancelled_error());
    }
    let (host, target) = split_https_endpoint(endpoint)?;
    let timeout_ms = timeout.as_millis().clamp(1, i32::MAX as u128) as i32;
    let agent = wide("OpenShazam");
    let host_wide = wide(&host);
    let method_wide = wide(method);
    let target_wide = wide(&target);
    let header_text = headers
        .iter()
        .map(|(name, value)| format!("{name}: {value}\r\n"))
        .collect::<String>();
    let headers_wide = header_text.encode_utf16().collect::<Vec<_>>();

    // SAFETY: WinHttpOpen owns the returned handle. Its UTF-16 inputs are
    // NUL-terminated and live through the call.
    let session = unsafe {
        WinHttpOpen(
            PCWSTR(agent.as_ptr()),
            access_type,
            PCWSTR::null(),
            PCWSTR::null(),
            WINHTTP_FLAG_ASYNC,
        )
    };
    let session = InternetHandle::new(session)
        .ok_or_else(|| Error::Transport("could not open the Windows HTTPS client".into()))?;
    // SAFETY: session is a live WinHTTP handle and all timeout values are positive.
    unsafe {
        WinHttpSetTimeouts(
            session.as_raw(),
            timeout_ms,
            timeout_ms,
            timeout_ms,
            timeout_ms,
        )
    }
    .map_err(|error| winhttp_error("could not configure the Windows HTTPS client", error))?;
    // SAFETY: this callback uses the WinHTTP ABI. Request callback context is
    // assigned below and retained until HANDLE_CLOSING arrives.
    unsafe {
        WinHttpSetStatusCallback(
            session.as_raw(),
            Some(winhttp_status_callback),
            WINHTTP_CALLBACK_FLAG_ALL_NOTIFICATIONS,
            0,
        )
    };

    // SAFETY: session is live and host_wide is NUL-terminated.
    let connection =
        unsafe { WinHttpConnect(session.as_raw(), PCWSTR(host_wide.as_ptr()), 443, 0) };
    let connection = InternetHandle::new(connection)
        .ok_or_else(|| Error::Transport("could not open the HTTPS connection".into()))?;
    // SAFETY: connection is live and request strings are NUL-terminated.
    let request = unsafe {
        WinHttpOpenRequest(
            connection.as_raw(),
            PCWSTR(method_wide.as_ptr()),
            PCWSTR(target_wide.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            ptr::null(),
            WINHTTP_FLAG_SECURE,
        )
    };
    let request = InternetHandle::new(request)
        .ok_or_else(|| Error::Transport("could not open the HTTPS request".into()))?;

    let redirect_policy = WINHTTP_OPTION_REDIRECT_POLICY_NEVER.to_ne_bytes();
    // SAFETY: request is live; redirect_policy is a DWORD byte slice.
    unsafe {
        WinHttpSetOption(
            Some(request.as_raw()),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&redirect_policy),
        )
    }
    .map_err(|error| winhttp_error("could not disable HTTPS redirects", error))?;
    if let (Some(pinned_ip), Ok(requested_ip)) = (pinned_ip, host.parse::<IpAddr>()) {
        if requested_ip != pinned_ip {
            return Err(Error::InvalidEndpoint(
                "HTTPS literal address does not match its pinned address".into(),
            ));
        }
    }
    let pinned_ip_text = pinned_ip
        .filter(|_| host.parse::<IpAddr>().is_err())
        .map(|ip| ip.to_string());
    let pinned_ip_wide = pinned_ip_text.as_deref().map(wide);
    if let Some(pinned_ip_wide) = &pinned_ip_wide {
        // SAFETY: request is live; the UTF-16 resolver override remains valid
        // for the duration of this synchronous option call. The URL host stays
        // unchanged for the HTTP Host header, SNI, and certificate validation.
        if let Err(error) = unsafe {
            WinHttpSetOption(
                Some(request.as_raw()),
                WINHTTP_OPTION_RESOLUTION_HOSTNAME,
                Some(std::slice::from_raw_parts(
                    pinned_ip_wide.as_ptr().cast::<u8>(),
                    pinned_ip_wide.len() * std::mem::size_of::<u16>(),
                )),
            )
        } {
            let code = (error.code().0 as u32) & 0xffff;
            if code == ERROR_WINHTTP_INVALID_OPTION {
                return Err(Error::PinnedResolutionUnavailable);
            }
            return Err(winhttp_error(
                "could not pin the HTTPS destination address",
                error,
            ));
        }
    }
    // SAFETY: WinHttpAddRequestHeaders takes a UTF-16 slice with explicit
    // length; headers_wide intentionally has no trailing NUL unit.
    unsafe { WinHttpAddRequestHeaders(request.as_raw(), &headers_wide, WINHTTP_ADDREQ_FLAG_ADD) }
        .map_err(|error| winhttp_error("could not set HTTPS request headers", error))?;

    let callback_state = Box::new(AsyncCallbackState::default());
    let context = (&*callback_state as *const AsyncCallbackState) as usize;
    let context_bytes = context.to_ne_bytes();
    // SAFETY: request is live and context_bytes contains the stable Box pointer
    // supplied to WinHTTP callbacks.
    unsafe {
        WinHttpSetOption(
            Some(request.as_raw()),
            WINHTTP_OPTION_CONTEXT_VALUE,
            Some(&context_bytes),
        )
    }
    .map_err(|error| winhttp_error("could not configure HTTPS cancellation", error))?;
    let request_raw = request.disarm();
    let request_closed = Arc::new(AtomicBool::new(false));
    let stop_monitor = Arc::new(AtomicBool::new(false));
    let api_lock = Arc::new(Mutex::new(()));

    let result = thread::scope(|scope| {
        let monitor_closed = Arc::clone(&request_closed);
        let monitor_stop = Arc::clone(&stop_monitor);
        let monitor_lock = Arc::clone(&api_lock);
        let monitor_request = request_raw as usize;
        let monitor = thread::Builder::new()
            .name("openshazam-winhttp-cancel".to_owned())
            .spawn_scoped(scope, move || {
                while !monitor_stop.load(Ordering::Acquire) {
                    if cancelled.load(Ordering::Acquire) {
                        let _guard = monitor_lock
                            .lock()
                            .unwrap_or_else(|error| error.into_inner());
                        close_async_request(monitor_request as *mut c_void, &monitor_closed);
                        return;
                    }
                    thread::sleep(Duration::from_millis(10));
                }
            });
        let result = match monitor {
            Ok(monitor) => {
                let result = run_async_request(
                    request_raw,
                    body,
                    max_response_bytes,
                    pinned_ip,
                    cancelled,
                    on_transport_started,
                    writer,
                    &callback_state,
                    &request_closed,
                    &api_lock,
                );
                stop_monitor.store(true, Ordering::Release);
                let _ = monitor.join();
                result
            }
            Err(error) => Err(Error::Transport(format!(
                "could not start HTTPS cancellation: {error}"
            ))),
        };
        {
            let _guard = api_lock.lock().unwrap_or_else(|error| error.into_inner());
            close_async_request(request_raw, &request_closed);
        }
        callback_state.wait_for_handle_closing();
        result
    });
    result
}

#[allow(clippy::too_many_arguments)]
fn run_async_request(
    request: *mut c_void,
    body: &[u8],
    max_response_bytes: u64,
    pinned_ip: Option<IpAddr>,
    cancelled: &AtomicBool,
    on_transport_started: &mut dyn FnMut(),
    writer: &mut impl Write,
    callback_state: &AsyncCallbackState,
    request_closed: &AtomicBool,
    api_lock: &Mutex<()>,
) -> Result<DownloadResponse, Error> {
    let body_ptr = (!body.is_empty()).then_some(body.as_ptr().cast::<c_void>());
    let body_length = u32::try_from(body.len())
        .map_err(|_| Error::BadResponse("HTTPS request body is too large".into()))?;
    on_transport_started();
    start_async_operation(callback_state, cancelled, request_closed, api_lock, || {
        // SAFETY: request is live; the optional body remains borrowed until the
        // response finishes, as required by WinHttpSendRequest.
        unsafe { WinHttpSendRequest(request, None, body_ptr, body_length, body_length, 0) }
    })?;
    wait_for_async_event(callback_state, cancelled, |event| {
        matches!(event, AsyncEvent::SendRequestComplete)
    })?;
    start_async_operation(callback_state, cancelled, request_closed, api_lock, || {
        // SAFETY: request is live and the asynchronous send has completed.
        unsafe { WinHttpReceiveResponse(request, ptr::null_mut()) }
    })?;
    wait_for_async_event(callback_state, cancelled, |event| {
        matches!(event, AsyncEvent::HeadersAvailable)
    })?;

    let mut status = 0u32;
    let mut status_bytes = std::mem::size_of::<u32>() as u32;
    // SAFETY: request is live and status is writable storage of the declared size.
    unsafe {
        WinHttpQueryHeaders(
            request,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&mut status as *mut u32).cast::<c_void>()),
            &mut status_bytes,
            ptr::null_mut(),
        )
    }
    .map_err(|error| winhttp_error("HTTPS response status was unavailable", error))?;
    let status = u16::try_from(status)
        .ok()
        .filter(|status| *status > 0)
        .ok_or_else(|| Error::BadResponse("HTTPS response status was invalid".into()))?;
    let location = query_optional_header(request, WINHTTP_QUERY_LOCATION)?;
    let content_type = query_optional_header(request, WINHTTP_QUERY_CONTENT_TYPE)?;
    let remote_ip = pinned_ip.map(|_| query_remote_ip(request)).transpose()?;
    let max_response_bytes = response_byte_limit(status, max_response_bytes);
    let mut bytes_written = 0u64;

    loop {
        let mut ignored_available = 0u32;
        start_async_operation(callback_state, cancelled, request_closed, api_lock, || {
            // SAFETY: request is live and the supplied DWORD is writable for this call.
            unsafe { WinHttpQueryDataAvailable(request, &mut ignored_available) }
        })?;
        let available = match wait_for_async_event(callback_state, cancelled, |event| {
            matches!(event, AsyncEvent::DataAvailable(_))
        })? {
            AsyncEvent::DataAvailable(value) => value,
            _ => unreachable!("the asynchronous event predicate accepts only byte counts"),
        };
        if available == 0 {
            break;
        }
        let remaining_with_sentinel = max_response_bytes
            .saturating_sub(bytes_written)
            .saturating_add(1);
        let read_length = (available as u64)
            .min(READ_BUFFER_BYTES as u64)
            .min(remaining_with_sentinel);
        let mut buffer = vec![0u8; read_length as usize];
        start_async_operation(callback_state, cancelled, request_closed, api_lock, || {
            // SAFETY: buffer stays live and unmodified until READ_COMPLETE arrives.
            unsafe {
                WinHttpReadData(
                    request,
                    buffer.as_mut_ptr().cast::<c_void>(),
                    read_length as u32,
                    ptr::null_mut(),
                )
            }
        })?;
        let bytes_read = match wait_for_async_event(callback_state, cancelled, |event| {
            matches!(event, AsyncEvent::ReadComplete(_))
        })? {
            AsyncEvent::ReadComplete(value) => value as usize,
            _ => unreachable!("the asynchronous event predicate accepts only byte counts"),
        };
        if bytes_read == 0 {
            break;
        }
        let remaining = max_response_bytes.saturating_sub(bytes_written);
        if bytes_read as u64 > remaining {
            return Err(Error::BadResponse(
                "HTTPS response exceeded the local size limit".into(),
            ));
        }
        writer.write_all(&buffer[..bytes_read]).map_err(|error| {
            Error::Transport(format!("could not write HTTPS response: {error}"))
        })?;
        bytes_written += bytes_read as u64;
    }
    writer
        .flush()
        .map_err(|error| Error::Transport(format!("could not finish HTTPS response: {error}")))?;
    Ok(DownloadResponse {
        status,
        location,
        content_type,
        remote_ip,
        bytes_written,
    })
}

fn start_async_operation(
    state: &AsyncCallbackState,
    cancelled: &AtomicBool,
    request_closed: &AtomicBool,
    api_lock: &Mutex<()>,
    operation: impl FnOnce() -> windows::core::Result<()>,
) -> Result<(), Error> {
    state.reset();
    let _guard = api_lock.lock().unwrap_or_else(|error| error.into_inner());
    if cancelled.load(Ordering::Acquire) || request_closed.load(Ordering::Acquire) {
        return Err(cancelled_error());
    }
    operation().map_err(|error| winhttp_error("HTTPS request failed", error))
}

#[derive(Clone, Copy, Debug)]
enum AsyncEvent {
    SendRequestComplete,
    HeadersAvailable,
    DataAvailable(u32),
    ReadComplete(u32),
    RequestError(u32),
}

#[derive(Default)]
struct CallbackInner {
    event: Option<AsyncEvent>,
    handle_closing: bool,
}

#[derive(Default)]
struct AsyncCallbackState {
    inner: Mutex<CallbackInner>,
    changed: Condvar,
}

impl AsyncCallbackState {
    fn reset(&self) {
        self.inner
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .event = None;
    }

    fn publish(&self, event: AsyncEvent) {
        let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
        inner.event = Some(event);
        self.changed.notify_all();
    }

    fn mark_handle_closing(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
        inner.handle_closing = true;
        self.changed.notify_all();
    }

    fn wait_for_handle_closing(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
        while !inner.handle_closing {
            inner = self
                .changed
                .wait(inner)
                .unwrap_or_else(|error| error.into_inner());
        }
    }
}

unsafe extern "system" fn winhttp_status_callback(
    _handle: *mut c_void,
    context: usize,
    status: u32,
    information: *mut c_void,
    information_length: u32,
) {
    if context == 0 {
        return;
    }
    // SAFETY: this is the stable context pointer installed on a live request;
    // its Box is kept until the HANDLE_CLOSING notification has been handled.
    let state = unsafe { &*(context as *const AsyncCallbackState) };
    match status {
        WINHTTP_CALLBACK_STATUS_SENDREQUEST_COMPLETE => {
            state.publish(AsyncEvent::SendRequestComplete)
        }
        WINHTTP_CALLBACK_STATUS_HEADERS_AVAILABLE => state.publish(AsyncEvent::HeadersAvailable),
        WINHTTP_CALLBACK_STATUS_DATA_AVAILABLE if !information.is_null() => {
            if information_length >= std::mem::size_of::<u32>() as u32 {
                // SAFETY: WinHTTP provides a DWORD for DATA_AVAILABLE.
                let value = unsafe { *(information.cast::<u32>()) };
                state.publish(AsyncEvent::DataAvailable(value));
            } else {
                state.publish(AsyncEvent::RequestError(ERROR_WINHTTP_CONNECTION_ERROR));
            }
        }
        WINHTTP_CALLBACK_STATUS_READ_COMPLETE => {
            state.publish(AsyncEvent::ReadComplete(information_length))
        }
        WINHTTP_CALLBACK_STATUS_REQUEST_ERROR if !information.is_null() => {
            if information_length >= std::mem::size_of::<WINHTTP_ASYNC_RESULT>() as u32 {
                // SAFETY: WinHTTP provides a WINHTTP_ASYNC_RESULT for REQUEST_ERROR.
                let result = unsafe { *(information.cast::<WINHTTP_ASYNC_RESULT>()) };
                state.publish(AsyncEvent::RequestError(result.dwError));
            } else {
                state.publish(AsyncEvent::RequestError(ERROR_WINHTTP_CONNECTION_ERROR));
            }
        }
        WINHTTP_CALLBACK_STATUS_HANDLE_CLOSING => state.mark_handle_closing(),
        _ => {}
    }
}

fn wait_for_async_event(
    state: &AsyncCallbackState,
    cancelled: &AtomicBool,
    matches_event: impl Fn(AsyncEvent) -> bool,
) -> Result<AsyncEvent, Error> {
    let mut inner = state
        .inner
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    loop {
        if let Some(event) = inner.event.take() {
            return match event {
                AsyncEvent::RequestError(_) if cancelled.load(Ordering::Acquire) => {
                    Err(cancelled_error())
                }
                AsyncEvent::RequestError(code) => {
                    Err(winhttp_error_code("HTTPS request failed", code))
                }
                event if matches_event(event) => Ok(event),
                _ => Err(Error::NetworkFailure(
                    "WinHTTP returned an unexpected asynchronous response".into(),
                )),
            };
        }
        if cancelled.load(Ordering::Acquire) {
            return Err(cancelled_error());
        }
        let (next, _) = state
            .changed
            .wait_timeout(inner, Duration::from_millis(25))
            .unwrap_or_else(|error| error.into_inner());
        inner = next;
    }
}

fn close_async_request(request: *mut c_void, closed: &AtomicBool) {
    if !closed.swap(true, Ordering::AcqRel) {
        // SAFETY: `api_lock` serializes this close against initiation of every
        // request operation, and the atomic guarantees a single close call.
        let _ = unsafe { WinHttpCloseHandle(request) };
    }
}

fn query_optional_header(request: *mut c_void, query: u32) -> Result<Option<String>, Error> {
    let mut value = vec![0u16; MAX_LOCATION_HEADER_UNITS];
    let mut byte_length = u32::try_from(value.len() * std::mem::size_of::<u16>())
        .map_err(|_| Error::BadResponse("HTTPS response header was too large".into()))?;
    // SAFETY: request has delivered response headers and value is writable for
    // the declared buffer length.
    match unsafe {
        WinHttpQueryHeaders(
            request,
            query,
            PCWSTR::null(),
            Some(value.as_mut_ptr().cast::<c_void>()),
            &mut byte_length,
            ptr::null_mut(),
        )
    } {
        Ok(()) => {
            let units = (byte_length as usize / std::mem::size_of::<u16>()).min(value.len());
            let location = String::from_utf16_lossy(&value[..units]);
            Ok(Some(location.trim_end_matches('\0').to_owned()))
        }
        Err(error) if ((error.code().0 as u32) & 0xffff) == ERROR_WINHTTP_HEADER_NOT_FOUND => {
            Ok(None)
        }
        Err(error) => Err(winhttp_error(
            "HTTPS response redirect header was unavailable",
            error,
        )),
    }
}

fn query_remote_ip(request: *mut c_void) -> Result<IpAddr, Error> {
    let mut information = WINHTTP_CONNECTION_INFO {
        cbSize: std::mem::size_of::<WINHTTP_CONNECTION_INFO>() as u32,
        ..Default::default()
    };
    let mut information_bytes = std::mem::size_of::<WINHTTP_CONNECTION_INFO>() as u32;
    // SAFETY: request has received its response and `information` is writable
    // storage of the exact structure size required by WinHttpQueryOption.
    unsafe {
        windows::Win32::Networking::WinHttp::WinHttpQueryOption(
            request,
            WINHTTP_OPTION_CONNECTION_INFO,
            Some((&mut information as *mut WINHTTP_CONNECTION_INFO).cast()),
            &mut information_bytes,
        )
    }
    .map_err(|error| winhttp_error("could not verify the HTTPS destination address", error))?;
    // SAFETY: `WINHTTP_CONNECTION_INFO::RemoteAddress` is a SOCKADDR_STORAGE
    // populated by WinHTTP according to its documented address family.
    unsafe { sockaddr_storage_ip(&information.RemoteAddress) }
        .ok_or_else(|| Error::BadResponse("HTTPS destination address was invalid".into()))
}

unsafe fn sockaddr_storage_ip(
    address: &windows::Win32::Networking::WinSock::SOCKADDR_STORAGE,
) -> Option<IpAddr> {
    if address.ss_family == AF_INET {
        // SAFETY: AF_INET means this storage contains a SOCKADDR_IN.
        let address = unsafe { &*(address as *const _ as *const SOCKADDR_IN) };
        // SAFETY: S_addr is the IPv4 address union member populated by Winsock.
        let octets = unsafe { address.sin_addr.S_un.S_addr.to_ne_bytes() };
        Some(IpAddr::V4(Ipv4Addr::from(octets)))
    } else if address.ss_family == AF_INET6 {
        // SAFETY: AF_INET6 means this storage contains a SOCKADDR_IN6.
        let address = unsafe { &*(address as *const _ as *const SOCKADDR_IN6) };
        // SAFETY: Byte is the IPv6 address union member populated by Winsock.
        let octets = unsafe { address.sin6_addr.u.Byte };
        Some(IpAddr::V6(Ipv6Addr::from(octets)))
    } else {
        None
    }
}

fn split_https_endpoint(endpoint: &str) -> Result<(String, String), Error> {
    let rest = endpoint.strip_prefix("https://").ok_or_else(|| {
        Error::InvalidEndpoint("Windows HTTPS transport only accepts HTTPS URLs".into())
    })?;
    if rest.is_empty() || !rest.is_ascii() || rest.bytes().any(|byte| byte.is_ascii_control()) {
        return Err(Error::InvalidEndpoint(
            "HTTPS endpoint contains invalid characters".into(),
        ));
    }
    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
    let host = if let Some(bracketed) = authority.strip_prefix('[') {
        let close = bracketed
            .find(']')
            .ok_or_else(|| Error::InvalidEndpoint("HTTPS endpoint authority is invalid".into()))?;
        let host = &bracketed[..close];
        let suffix = &bracketed[close + 1..];
        if !suffix.is_empty() && suffix != ":443" {
            return Err(Error::InvalidEndpoint(
                "HTTPS endpoint authority is invalid".into(),
            ));
        }
        if host.parse::<Ipv6Addr>().is_err() {
            return Err(Error::InvalidEndpoint(
                "HTTPS endpoint authority is invalid".into(),
            ));
        }
        host
    } else {
        match authority.rsplit_once(':') {
            Some((host, port)) if !host.contains(':') && port == "443" => host,
            Some(_) if authority.contains(':') => {
                return Err(Error::InvalidEndpoint(
                    "HTTPS endpoint authority is invalid".into(),
                ));
            }
            _ => authority,
        }
    };
    if host.is_empty()
        || host.contains(['@', '#', '?', '\\', '[', ']'])
        || path.contains(['#', '\\'])
    {
        return Err(Error::InvalidEndpoint(
            "HTTPS endpoint authority or path is invalid".into(),
        ));
    }
    Ok((
        host.to_owned(),
        if path.is_empty() {
            "/".to_owned()
        } else {
            format!("/{path}")
        },
    ))
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

fn cancelled_error() -> Error {
    Error::Transport("HTTPS request was cancelled".into())
}

fn response_byte_limit(status: u16, configured_limit: u64) -> u64 {
    if (300..400).contains(&status) {
        configured_limit.min(MAX_REDIRECT_BODY_BYTES)
    } else {
        configured_limit
    }
}

fn winhttp_error(operation: &str, error: windows::core::Error) -> Error {
    winhttp_error_code(operation, (error.code().0 as u32) & 0xffff)
}

fn winhttp_error_code(operation: &str, code: u32) -> Error {
    if matches!(
        code,
        ERROR_WINHTTP_NAME_NOT_RESOLVED
            | ERROR_WINHTTP_CANNOT_CONNECT
            | ERROR_WINHTTP_CONNECTION_ERROR
    ) {
        Error::Offline(format!("{operation} (WinHTTP error {code})"))
    } else {
        Error::NetworkFailure(format!("{operation} (WinHTTP error {code})"))
    }
}

struct InternetHandle(*mut c_void);

impl InternetHandle {
    fn new(raw: *mut c_void) -> Option<Self> {
        (!raw.is_null()).then_some(Self(raw))
    }

    fn as_raw(&self) -> *mut c_void {
        self.0
    }

    fn disarm(mut self) -> *mut c_void {
        let raw = self.0;
        self.0 = ptr::null_mut();
        raw
    }
}

impl Drop for InternetHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: this wrapper owns the live handle returned by WinHTTP.
            let _ = unsafe { WinHttpCloseHandle(self.0) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        response_byte_limit, split_https_endpoint, wait_for_async_event, winhttp_error_code,
        AsyncCallbackState, ERROR_WINHTTP_CANNOT_CONNECT, ERROR_WINHTTP_CONNECTION_ERROR,
        ERROR_WINHTTP_NAME_NOT_RESOLVED, MAX_REDIRECT_BODY_BYTES,
    };
    use crate::Error;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn windows_https_endpoint_split_keeps_path_and_query() {
        assert_eq!(
            split_https_endpoint("https://config.shazam.com/config/v1?locale=ja_JP").unwrap(),
            ("config.shazam.com".into(), "/config/v1?locale=ja_JP".into())
        );
        assert!(split_https_endpoint("http://amp.shazam.com/path").is_err());
        assert_eq!(
            split_https_endpoint("https://amp.shazam.com:443/path").unwrap(),
            ("amp.shazam.com".into(), "/path".into())
        );
        assert_eq!(
            split_https_endpoint("https://[2606:4700::1111]/cover.webp?size=200").unwrap(),
            ("2606:4700::1111".into(), "/cover.webp?size=200".into())
        );
        assert!(split_https_endpoint("https://[::1]:8443/path").is_err());
    }

    #[test]
    fn windows_network_and_dns_failures_are_typed_as_offline() {
        for code in [
            ERROR_WINHTTP_NAME_NOT_RESOLVED,
            ERROR_WINHTTP_CANNOT_CONNECT,
            ERROR_WINHTTP_CONNECTION_ERROR,
        ] {
            assert!(matches!(
                winhttp_error_code("HTTPS request failed", code),
                Error::Offline(_)
            ));
        }
        assert!(matches!(
            winhttp_error_code("HTTPS request failed", 12_032),
            Error::NetworkFailure(_)
        ));
    }

    #[test]
    fn redirect_bodies_have_a_separate_bounded_limit() {
        assert_eq!(response_byte_limit(302, u64::MAX), MAX_REDIRECT_BODY_BYTES);
        assert_eq!(response_byte_limit(200, u64::MAX), u64::MAX);
        assert_eq!(response_byte_limit(302, 32), 32);
    }

    #[test]
    fn pending_async_winhttp_operation_returns_promptly_when_cancelled() {
        let state = AsyncCallbackState::default();
        let cancelled = AtomicBool::new(true);
        let started = std::time::Instant::now();
        let result = wait_for_async_event(&state, &cancelled, |_| true);

        assert!(matches!(result, Err(Error::Transport(message)) if message.contains("cancelled")));
        assert!(started.elapsed() < std::time::Duration::from_millis(25));
    }
}
