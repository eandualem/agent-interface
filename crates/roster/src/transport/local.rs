//! HTTP over an authenticated local Unix connection. No TCP fallback.

use std::{
    fs,
    future::Future,
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::Path,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll, Waker},
    time::Duration,
};

use http_body_util::{BodyExt, Full};
use hyper::{Request, body::Bytes};
use hyper_util::rt::TokioIo;
use tokio::net::UnixStream;

/// Cooperative cancellation signal for long-lived local SSE streams.
/// Calling [`Self::stop`] wakes any awaiting stream immediately without
/// periodic polling.
#[derive(Clone, Default)]
pub struct Cancel(Arc<CancelState>);

#[derive(Default)]
struct CancelState {
    stopped: AtomicBool,
    waiters: Mutex<Waiters>,
}

#[derive(Default)]
struct Waiters {
    next_id: u64,
    entries: Vec<(u64, Waker)>,
}

impl Cancel {
    /// Create a live cancellation token.
    pub fn new() -> Self {
        Self::default()
    }

    /// Signal cancellation and wake every awaiting stream immediately.
    pub fn stop(&self) {
        self.0.stopped.store(true, Ordering::Release);
        let entries = {
            let mut guard = self.0.waiters.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut guard.entries)
        };
        for (_, waker) in entries {
            waker.wake();
        }
    }

    /// Whether [`Self::stop`] has been called.
    fn is_stopped(&self) -> bool {
        self.0.stopped.load(Ordering::Acquire)
    }

    /// Whether the stream should continue running.
    pub fn is_live(&self) -> bool {
        !self.is_stopped()
    }

    fn cancelled(&self) -> Cancelled<'_> {
        Cancelled {
            cancel: self,
            id: None,
        }
    }
}

struct Cancelled<'a> {
    cancel: &'a Cancel,
    id: Option<u64>,
}

impl Future for Cancelled<'_> {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.cancel.is_stopped() {
            return Poll::Ready(());
        }
        let mut guard = self
            .cancel
            .0
            .waiters
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // Re-check under the lock so a concurrent `stop()` cannot slip
        // between the fast check and waker registration.
        if self.cancel.is_stopped() {
            return Poll::Ready(());
        }
        if let Some(id) = self.id
            && let Some((_, waker)) = guard
                .entries
                .iter_mut()
                .find(|(entry_id, _)| *entry_id == id)
        {
            if !waker.will_wake(cx.waker()) {
                *waker = cx.waker().clone();
            }
            return Poll::Pending;
        }
        let id = guard.next_id;
        guard.next_id = guard.next_id.wrapping_add(1);
        guard.entries.push((id, cx.waker().clone()));
        self.id = Some(id);
        Poll::Pending
    }
}

impl Drop for Cancelled<'_> {
    fn drop(&mut self) {
        if let Some(id) = self.id.take() {
            let mut guard = self
                .cancel
                .0
                .waiters
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(pos) = guard
                .entries
                .iter()
                .position(|(entry_id, _)| *entry_id == id)
            {
                guard.entries.swap_remove(pos);
            }
        }
    }
}

enum Select<T> {
    Cancelled,
    Done(T),
}

async fn or_cancel<F: Future>(cancel: &Cancel, fut: F) -> Select<F::Output> {
    let mut fut = std::pin::pin!(fut);
    let mut cancelled = std::pin::pin!(cancel.cancelled());
    std::future::poll_fn(|cx| {
        if cancelled.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Select::Cancelled);
        }
        match fut.as_mut().poll(cx) {
            Poll::Ready(out) => Poll::Ready(Select::Done(out)),
            Poll::Pending => Poll::Pending,
        }
    })
    .await
}

struct Authentication<'a> {
    /// Sent as `x-agent-interface-profile-id`. The owner-only socket is the
    /// credential, so nothing else authenticates a request. Left out for a
    /// route of the service itself, such as `/health`.
    profile_id: Option<&'a str>,
    /// Sent as `x-agent-interface-request-id`, so a repeat after a lost reply gets
    /// the first result. Left out, the Rust service makes one.
    request_id: Option<&'a str>,
}

/// Bounded status and body, including structured refusal details.
pub(crate) struct Response {
    pub status: u16,
    pub body: Vec<u8>,
    pub sheet_warnings: Option<Vec<u8>>,
}

pub(crate) fn profile_response(
    socket: &str,
    path: &str,
    profile_id: &str,
    body: Option<Vec<u8>>,
    limit: usize,
    timeout: Duration,
) -> Result<Response, Option<u16>> {
    let auth = Authentication {
        profile_id: Some(profile_id),
        request_id: None,
    };
    exchange(socket, method(&body), path, auth, body, limit, timeout)
}

/// As [`profile_response`] for a GET, which is not sent, or stops waiting
/// unanswered, once `live` is false: a read nobody wants any more does not
/// hold its caller.
pub(crate) fn profile_read(
    socket: &str,
    path: &str,
    profile_id: &str,
    limit: usize,
    timeout: Duration,
    live: &dyn Fn() -> bool,
) -> Result<Response, Option<u16>> {
    let auth = Authentication {
        profile_id: Some(profile_id),
        request_id: None,
    };
    exchange_if(socket, "GET", path, auth, None, JSON, live, limit, timeout)
}

/// Read a route of the service itself, such as `/health`, which names no profile.
pub(crate) fn service_response(
    socket: &str,
    path: &str,
    limit: usize,
    timeout: Duration,
) -> Result<Response, Option<u16>> {
    let auth = Authentication {
        profile_id: None,
        request_id: None,
    };
    exchange(socket, "GET", path, auth, None, limit, timeout)
}

/// Send a write request on this machine's service socket (`service.sock`),
/// without a profile header, carrying an optional request ID header.
pub(crate) fn service_write(
    socket: &str,
    method: &'static str,
    path: &str,
    body: Option<Vec<u8>>,
    request_id: Option<&str>,
    limit: usize,
    timeout: Duration,
) -> Result<Response, Option<u16>> {
    let auth = Authentication {
        profile_id: None,
        request_id,
    };
    exchange(socket, method, path, auth, body, limit, timeout)
}

/// Change a resource on a verified profile connection with `method`, under
/// `request_id` when one is given.
#[allow(clippy::too_many_arguments)]
pub(crate) fn profile_write(
    socket: &str,
    method: &'static str,
    path: &str,
    profile_id: &str,
    body: Option<Vec<u8>>,
    request_id: Option<&str>,
    limit: usize,
    timeout: Duration,
) -> Result<Response, Option<u16>> {
    let auth = Authentication {
        profile_id: Some(profile_id),
        request_id,
    };
    exchange(socket, method, path, auth, body, limit, timeout)
}

/// Post `body`, a file of type `content_type` such as `image/png`, on a
/// verified profile connection.
#[allow(clippy::too_many_arguments)]
pub(crate) fn profile_upload(
    socket: &str,
    path: &str,
    profile_id: &str,
    body: Bytes,
    request_id: Option<&str>,
    content_type: &str,
    limit: usize,
    timeout: Duration,
) -> Result<Response, Option<u16>> {
    let auth = Authentication {
        profile_id: Some(profile_id),
        request_id,
    };
    exchange_if(
        socket,
        "POST",
        path,
        auth,
        Some(body),
        content_type,
        &|| true,
        limit,
        timeout,
    )
}

/// The type of every body but an uploaded file's.
const JSON: &str = "application/json";

fn method(body: &Option<Vec<u8>>) -> &'static str {
    if body.is_some() { "POST" } else { "GET" }
}

/// The effective user, once `socket` is this user's private socket in this
/// user's private folder.
pub(crate) fn owned(socket: &Path) -> Result<u32, Option<u16>> {
    let uid = rustix::process::geteuid().as_raw();
    let metadata = fs::symlink_metadata(socket).map_err(|error| {
        tracing::debug!(event = "provider_socket_metadata_failed", error_kind = ?error.kind(), os_error = error.raw_os_error(), "Provider socket metadata unavailable");
        None
    })?;
    let parent = fs::metadata(socket.parent().ok_or(None)?).map_err(|_| None)?;
    if !socket.is_absolute()
        || !metadata.file_type().is_socket()
        || metadata.uid() != uid
        || metadata.mode() & 0o777 != 0o600
        || !parent.is_dir()
        || parent.uid() != uid
        || parent.mode() & 0o777 != 0o700
    {
        tracing::debug!(
            event = "provider_socket_rejected",
            "Provider socket ownership or permissions invalid"
        );
        return Err(None);
    }
    Ok(uid)
}

fn exchange(
    socket: &str,
    method: &'static str,
    path: &str,
    auth: Authentication<'_>,
    body: Option<Vec<u8>>,
    limit: usize,
    timeout: Duration,
) -> Result<Response, Option<u16>> {
    exchange_if(
        socket,
        method,
        path,
        auth,
        body.map(Bytes::from),
        JSON,
        &|| true,
        limit,
        timeout,
    )
}

/// As [`exchange`], sending the request only if `live` still holds once the
/// connection is open and its peer checked, and giving up, unanswered, once
/// it is false. Only a read may give up early: a write stopped in flight
/// would leave its outcome unknown.
#[allow(clippy::too_many_arguments)]
fn exchange_if(
    socket: &str,
    method: &'static str,
    path: &str,
    auth: Authentication<'_>,
    body: Option<Bytes>,
    content_type: &str,
    live: &dyn Fn() -> bool,
    limit: usize,
    timeout: Duration,
) -> Result<Response, Option<u16>> {
    let socket = Path::new(socket);
    let uid = owned(socket)?;
    // The runtime is scoped to this request. Dropping it also cancels the HTTP
    // connection task on timeout, including a peer that never finishes its body.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| None)?;
    runtime.block_on(async {
        let exchange = async {
            let stream = UnixStream::connect(socket).await.map_err(|error| {
                tracing::debug!(event = "provider_socket_connect_failed", error_kind = ?error.kind(), os_error = error.raw_os_error(), "Provider socket connection failed");
                None
            })?;
            if stream.peer_cred().map_err(|_| None)?.uid() != uid {
                tracing::debug!(event = "provider_peer_rejected", "Provider peer identity rejected");
                return Err(None);
            }
            // Check the connected peer before sending anything.
            let mut request = Request::builder()
                .method(method)
                .uri(path)
                .header("Host", "localhost")
                .header("Connection", "close");
            if body.is_some() {
                request = request.header("Content-Type", content_type);
            }
            if let Some(id) = auth.profile_id {
                request = request.header("X-Agent-Interface-Profile-ID", id);
            }
            if let Some(id) = auth.request_id {
                request = request.header("X-Agent-Interface-Request-ID", id);
            }
            let request = request
                .body(Full::new(body.unwrap_or_default()))
                .map_err(|_| None)?;
            let (mut sender, connection) =
                hyper::client::conn::http1::handshake(TokioIo::new(stream))
                    .await
                    .map_err(|_| None)?;
            let connection = tokio::spawn(connection);
            if !live() {
                connection.abort();
                return Err(None);
            }
            let result = async {
                let response = sender.send_request(request).await.map_err(|_| None)?;
                let status = response.status().as_u16();
                let sheet_warnings = match response.headers().get("X-Agent-Interface-Sheet-Warnings") {
                    Some(header) if header.as_bytes().len() <= 4096 => {
                        Some(header.as_bytes().to_vec())
                    }
                    Some(_) => return Err(None),
                    None => None,
                };
                let mut body = response.into_body();
                let mut bytes = Vec::new();
                while let Some(frame) = body.frame().await {
                    if let Ok(data) = frame.map_err(|_| None)?.into_data() {
                        let remaining = limit.saturating_add(1).saturating_sub(bytes.len());
                        bytes.extend_from_slice(&data[..data.len().min(remaining)]);
                        if bytes.len() > limit {
                            break;
                        }
                    }
                }
                Ok(Response {
                    status,
                    body: bytes,
                    sheet_warnings,
                })
            }
            .await;
            connection.abort();
            result
        };
        // Wait in steps, as a stream does, so a read nobody wants any more
        // stops within one step instead of at its deadline.
        let mut exchange = std::pin::pin!(exchange);
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let step = deadline.min(tokio::time::Instant::now() + STEP);
            match tokio::time::timeout_at(step, &mut exchange).await {
                Ok(result) => break result,
                Err(_) if step == deadline || !live() => break Err(None),
                Err(_) => {}
            }
        }
    })
}

/// How long a stopped reader may take to notice.
const STEP: Duration = Duration::from_millis(250);

/// How long a streamed transfer waits for Core to deliver the next byte before
/// giving up. The clock restarts after the caller's chunk callback returns so
/// only time spent waiting for Core counts. There is no whole-transfer
/// deadline: a large download that keeps making progress may run as long as it
/// needs.
pub(crate) const STALL_TIMEOUT: Duration = Duration::from_secs(95);

/// Maximum error response body buffered for structured refusal parsing on a
/// non-2xx transfer reply.
const TRANSFER_ERROR_BODY_LIMIT: usize = 16 * 1024;

/// HTTP method supported by [`profile_transfer`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TransferMethod {
    Get,
    Head,
}

impl TransferMethod {
    fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Head => "HEAD",
        }
    }
}

/// Verified status and single-valued headers inspected before any transfer
/// body is read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TransferHead {
    pub status: u16,
    pub content_length: Option<u64>,
    pub content_range: Option<String>,
    pub etag: Option<String>,
    pub accept_ranges: Option<String>,
}

/// Failure from [`profile_transfer`].
#[derive(Debug)]
pub(crate) enum TransferError<E> {
    /// Local socket unavailable, peer check failed, or connection broke before
    /// a response arrived.
    Unavailable,
    /// Stopped by `cancel` or `live`.
    Cancelled,
    /// No byte arrived within the stall guard window.
    Stalled,
    /// The HTTP stream broke before the response body completed.
    Incomplete,
    /// Response violated the transfer contract (redirect, non-identity
    /// `Content-Encoding`, `Transfer-Encoding` or missing `Content-Length` on
    /// success, duplicate/malformed header, or oversized error body).
    Invalid,
    /// Non-2xx, non-3xx HTTP reply (4xx/5xx), with its parsed headers and
    /// bounded body (always empty for `HEAD`).
    Http { head: TransferHead, body: Vec<u8> },
    /// Caller's `on_head` or `on_chunk` callback rejected the transfer.
    Callback(E),
}

enum WaitOutcome<T> {
    Done(T),
    Cancelled,
    Stalled,
}

/// Poll `fut` until completion, immediate `cancel`, `live` turning false
/// (checked every [`STEP`]), or `stall_timeout` elapsing.
async fn wait_step<F: Future>(
    cancel: Option<&Cancel>,
    live: &dyn Fn() -> bool,
    stall_timeout: Duration,
    fut: F,
) -> WaitOutcome<F::Output> {
    let mut fut = std::pin::pin!(fut);
    let deadline = tokio::time::Instant::now() + stall_timeout;
    loop {
        if !live() || cancel.is_some_and(Cancel::is_stopped) {
            return WaitOutcome::Cancelled;
        }
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return WaitOutcome::Stalled;
        }
        let step = deadline.min(now + STEP);
        let timed = tokio::time::timeout_at(step, &mut fut);
        let stepped = match cancel {
            Some(cancel) => or_cancel(cancel, timed).await,
            None => Select::Done(timed.await),
        };
        match stepped {
            Select::Cancelled => return WaitOutcome::Cancelled,
            Select::Done(Ok(output)) => return WaitOutcome::Done(output),
            Select::Done(Err(_)) => {
                if !live() || cancel.is_some_and(Cancel::is_stopped) {
                    return WaitOutcome::Cancelled;
                }
                if step == deadline {
                    return WaitOutcome::Stalled;
                }
            }
        }
    }
}

/// Parse an unsigned 64-bit decimal integer consisting solely of ASCII digits.
fn parse_ascii_u64(raw: &str) -> Option<u64> {
    if raw.is_empty() || !raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    raw.parse().ok()
}

fn single_header<'a>(headers: &'a hyper::HeaderMap, name: &str) -> Result<Option<&'a str>, ()> {
    let mut values = headers.get_all(name).iter();
    let Some(first) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some() {
        return Err(());
    }
    first.to_str().map(Some).map_err(|_| ())
}

fn parse_transfer_head(status: u16, headers: &hyper::HeaderMap) -> Result<TransferHead, ()> {
    for value in headers.get_all("content-encoding") {
        let text = value.to_str().map_err(|_| ())?.trim();
        if !text.eq_ignore_ascii_case("identity") {
            return Err(());
        }
    }
    let success = (200..300).contains(&status);
    if success && headers.contains_key("transfer-encoding") {
        return Err(());
    }
    let content_length = match single_header(headers, "content-length")? {
        Some(raw) => Some(parse_ascii_u64(raw.trim()).ok_or(())?),
        None => None,
    };
    if success && content_length.is_none() {
        return Err(());
    }
    let content_range = single_header(headers, "content-range")?.map(str::to_owned);
    let etag = single_header(headers, "etag")?.map(str::to_owned);
    let accept_ranges = single_header(headers, "accept-ranges")?.map(str::to_owned);
    Ok(TransferHead {
        status,
        content_length,
        content_range,
        etag,
        accept_ranges,
    })
}

async fn read_transfer_body<E, F>(
    mut body: hyper::body::Incoming,
    stall_timeout: Duration,
    cancel: Option<&Cancel>,
    live: &dyn Fn() -> bool,
    mut on_chunk: F,
) -> Result<(), TransferError<E>>
where
    F: FnMut(&[u8]) -> Result<(), TransferError<E>>,
{
    let mut last_byte = tokio::time::Instant::now();
    loop {
        let remaining = stall_timeout.saturating_sub(last_byte.elapsed());
        match wait_step(cancel, live, remaining, body.frame()).await {
            WaitOutcome::Cancelled => return Err(TransferError::Cancelled),
            WaitOutcome::Stalled => return Err(TransferError::Stalled),
            WaitOutcome::Done(None) => return Ok(()),
            WaitOutcome::Done(Some(Err(_))) => return Err(TransferError::Incomplete),
            WaitOutcome::Done(Some(Ok(frame))) => {
                if let Ok(data) = frame.into_data()
                    && !data.is_empty()
                {
                    on_chunk(&data)?;
                    last_byte = tokio::time::Instant::now();
                }
            }
        }
    }
}

/// Stream one authenticated `GET` or `HEAD` transfer on `socket` without a
/// whole-transfer deadline. Refuses redirects, non-identity `Content-Encoding`,
/// and any 2xx response missing `Content-Length` or carrying `Transfer-Encoding`.
/// Inspects status and headers via `on_head` before reading the body, then
/// passes each non-empty body chunk to `on_chunk`. Stops immediately on
/// `cancel`, within [`STEP`] on `!live()`, or if no byte arrives for
/// `stall_timeout`. Dropping the scoped runtime closes the socket on every exit.
#[allow(clippy::too_many_arguments)]
pub(crate) fn profile_transfer<E>(
    socket: &str,
    method: TransferMethod,
    path: &str,
    profile_id: &str,
    headers: &[(&str, &str)],
    stall_timeout: Duration,
    cancel: Option<&Cancel>,
    live: &dyn Fn() -> bool,
    on_head: &mut dyn FnMut(&TransferHead) -> Result<(), E>,
    on_chunk: &mut dyn FnMut(&[u8]) -> Result<(), E>,
) -> Result<(), TransferError<E>> {
    if !live() || cancel.is_some_and(Cancel::is_stopped) {
        return Err(TransferError::Cancelled);
    }
    let socket = Path::new(socket);
    let uid = owned(socket).map_err(|_| TransferError::Unavailable)?;
    // Dropping the runtime closes the connection and ends its tasks on every exit path.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| TransferError::Unavailable)?;
    runtime.block_on(async {
        let open = async {
            let stream = UnixStream::connect(socket).await.map_err(|error| {
                tracing::debug!(
                    event = "provider_socket_connect_failed",
                    error_kind = ?error.kind(),
                    os_error = error.raw_os_error(),
                    "Provider socket connection failed"
                );
                TransferError::Unavailable
            })?;
            if stream
                .peer_cred()
                .map_err(|_| TransferError::Unavailable)?
                .uid()
                != uid
            {
                tracing::debug!(
                    event = "provider_peer_rejected",
                    "Provider peer identity rejected"
                );
                return Err(TransferError::Unavailable);
            }
            let mut builder = Request::builder()
                .method(method.as_str())
                .uri(path)
                .header("Host", "localhost")
                .header("Connection", "close")
                .header("Accept-Encoding", "identity")
                .header("X-Agent-Interface-Profile-ID", profile_id);
            for &(name, value) in headers {
                builder = builder.header(name, value);
            }
            let request = builder
                .body(Full::new(Bytes::new()))
                .map_err(|_| TransferError::Invalid)?;
            let (mut sender, connection) =
                hyper::client::conn::http1::handshake(TokioIo::new(stream))
                    .await
                    .map_err(|_| TransferError::Unavailable)?;
            tokio::spawn(connection);
            if !live() || cancel.is_some_and(Cancel::is_stopped) {
                return Err(TransferError::Cancelled);
            }
            let response = sender.send_request(request).await.map_err(|error| {
                if error.is_parse() {
                    TransferError::Invalid
                } else {
                    TransferError::Unavailable
                }
            })?;
            Ok::<_, TransferError<E>>((sender, response))
        };
        let (_sender, response) = match wait_step(cancel, live, stall_timeout, open).await {
            WaitOutcome::Cancelled => return Err(TransferError::Cancelled),
            WaitOutcome::Stalled => return Err(TransferError::Stalled),
            WaitOutcome::Done(result) => result?,
        };
        let status = response.status().as_u16();
        if !(200..300).contains(&status) && status < 400 {
            return Err(TransferError::Invalid);
        }
        let head =
            parse_transfer_head(status, response.headers()).map_err(|()| TransferError::Invalid)?;
        if !(200..300).contains(&status) {
            if method == TransferMethod::Head {
                return Err(TransferError::Http {
                    head,
                    body: Vec::new(),
                });
            }
            let mut bytes = Vec::new();
            read_transfer_body(response.into_body(), stall_timeout, cancel, live, |data| {
                if bytes.len().saturating_add(data.len()) > TRANSFER_ERROR_BODY_LIMIT {
                    return Err(TransferError::Invalid);
                }
                bytes.extend_from_slice(data);
                Ok(())
            })
            .await?;
            return Err(TransferError::Http { head, body: bytes });
        }

        on_head(&head).map_err(TransferError::Callback)?;
        if method == TransferMethod::Head {
            return Ok(());
        }
        read_transfer_body(response.into_body(), stall_timeout, cancel, live, |data| {
            on_chunk(data).map_err(TransferError::Callback)
        })
        .await
    })
}

/// Connect to `socket`, check that its peer is `uid`, and ask for the event
/// stream at `path`. The sender is returned with the response, to keep the
/// connection open while the body is read.
async fn open_stream(
    socket: &Path,
    uid: u32,
    path: &str,
    profile_id: Option<&str>,
    cursor: Option<&str>,
) -> Result<
    (
        hyper::client::conn::http1::SendRequest<Full<Bytes>>,
        hyper::Response<hyper::body::Incoming>,
    ),
    Option<u16>,
> {
    let stream = UnixStream::connect(socket).await.map_err(|_| None)?;
    if stream.peer_cred().map_err(|_| None)?.uid() != uid {
        return Err(None);
    }
    let mut request = Request::builder()
        .method("GET")
        .uri(path)
        .header("Host", "localhost")
        .header("Accept", "text/event-stream");
    if let Some(id) = profile_id {
        request = request.header("X-Agent-Interface-Profile-ID", id);
    }
    let request = if let Some(cursor) = cursor {
        request.header("Last-Event-ID", cursor)
    } else {
        request
    };
    let request = request.body(Full::new(Bytes::new())).map_err(|_| None)?;
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|_| None)?;
    tokio::spawn(connection);
    let response = sender.send_request(request).await.map_err(|_| None)?;
    Ok((sender, response))
}

/// Read a response body that never ends, such as Server-Sent Events, until
/// `live` is false, handing each chunk to `chunk` as it arrives. An error is a
/// refusal's status, or none when the stream broke, `chunk` returned false or
/// nothing arrived for `quiet`. A stream of this machine's own service names
/// no profile.
pub(crate) fn stream(
    socket: &str,
    path: &str,
    profile_id: Option<&str>,
    cursor: Option<&str>,
    quiet: Duration,
    live: &dyn Fn() -> bool,
    chunk: &mut dyn FnMut(&[u8]) -> bool,
) -> Result<(), Option<u16>> {
    let socket = Path::new(socket);
    let uid = owned(socket)?;
    // Dropping the runtime closes the connection, as for a single request.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| None)?;
    runtime.block_on(async {
        let open = open_stream(socket, uid, path, profile_id, cursor);
        // A peer that accepts and then says nothing must not hold a stopped
        // reader for the whole deadline.
        let mut open = std::pin::pin!(open);
        let mut waited = Duration::ZERO;
        let (_sender, response) = loop {
            match tokio::time::timeout(STEP, &mut open).await {
                Ok(opened) => break opened?,
                Err(_) if !live() => return Ok(()),
                Err(_) => {
                    waited += STEP;
                    if waited >= Duration::from_secs(15) {
                        return Err(None);
                    }
                }
            }
        };
        if !response.status().is_success() {
            return Err(Some(response.status().as_u16()));
        }
        let mut body = response.into_body();
        let mut silent = Duration::ZERO;
        while live() {
            match tokio::time::timeout(STEP, body.frame()).await {
                Err(_) => {
                    silent += STEP;
                    if silent >= quiet {
                        return Err(None);
                    }
                }
                Ok(None) => return Err(None),
                Ok(Some(frame)) => {
                    if let Ok(data) = frame.map_err(|_| None)?.into_data() {
                        silent = Duration::ZERO;
                        if !chunk(&data) {
                            return Err(None);
                        }
                    }
                }
            }
        }
        Ok(())
    })
}

/// As [`stream`], but woken directly by `cancel` instead of polling every
/// 250 ms while the stream is quiet.
pub(crate) fn stream_with_cancel(
    socket: &str,
    path: &str,
    profile_id: Option<&str>,
    cursor: Option<&str>,
    quiet: Duration,
    cancel: &Cancel,
    chunk: &mut dyn FnMut(&[u8]) -> bool,
) -> Result<(), Option<u16>> {
    if cancel.is_stopped() {
        return Ok(());
    }
    let socket = Path::new(socket);
    let uid = owned(socket)?;
    // Dropping the runtime closes the connection, as for a single request.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| None)?;
    runtime.block_on(async {
        let open = open_stream(socket, uid, path, profile_id, cursor);
        let (_sender, response) =
            match or_cancel(cancel, tokio::time::timeout(Duration::from_secs(15), open)).await {
                Select::Cancelled => return Ok(()),
                Select::Done(Err(_)) => return Err(None),
                Select::Done(Ok(opened)) => opened?,
            };
        if !response.status().is_success() {
            return Err(Some(response.status().as_u16()));
        }
        let mut body = response.into_body();
        loop {
            match or_cancel(cancel, tokio::time::timeout(quiet, body.frame())).await {
                Select::Cancelled => return Ok(()),
                Select::Done(Err(_)) => return Err(None),
                Select::Done(Ok(None)) => return Err(None),
                Select::Done(Ok(Some(frame))) => {
                    if let Ok(data) = frame.map_err(|_| None)?.into_data()
                        && !chunk(&data)
                    {
                        return Err(None);
                    }
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use std::{
        io::Write,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
            mpsc,
        },
        task::{Context, Poll, Wake, Waker},
        thread,
        time::Duration,
    };

    use agent_interface_test_support::unix_http;

    use super::*;

    struct CountWake(AtomicUsize);
    impl Wake for CountWake {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn cancel_stop_wakes_live_waiter_and_never_wakes_dropped_waiter() {
        let cancel = Cancel::new();
        let dropped_wakes = Arc::new(CountWake(AtomicUsize::new(0)));
        let dropped_waker = Waker::from(Arc::clone(&dropped_wakes));
        let mut dropped_cx = Context::from_waker(&dropped_waker);

        // Register a waiter and drop it before stop().
        {
            let mut dropped = std::pin::pin!(cancel.cancelled());
            assert_eq!(dropped.as_mut().poll(&mut dropped_cx), Poll::Pending);
        }

        // Register a second waiter that stays alive across stop().
        let live_wakes = Arc::new(CountWake(AtomicUsize::new(0)));
        let live_waker = Waker::from(Arc::clone(&live_wakes));
        let mut live_cx = Context::from_waker(&live_waker);
        let mut waiter = std::pin::pin!(cancel.cancelled());
        assert_eq!(waiter.as_mut().poll(&mut live_cx), Poll::Pending);
        assert_eq!(live_wakes.0.load(Ordering::SeqCst), 0);

        cancel.stop();
        assert_eq!(dropped_wakes.0.load(Ordering::SeqCst), 0);
        assert_eq!(live_wakes.0.load(Ordering::SeqCst), 1);
        assert_eq!(waiter.as_mut().poll(&mut live_cx), Poll::Ready(()));
    }

    #[test]
    fn service_response_omits_profile_id_header() {
        let dir = tempfile::tempdir().unwrap();
        let (path, listener) = unix_http::bind_private(dir.path(), "local.sock").unwrap();
        let socket = path.to_str().unwrap().to_owned();

        let server = thread::spawn(move || {
            let mut stream =
                unix_http::accept(&listener, Duration::from_secs(5), "service request").unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let headers = unix_http::read_headers(&mut stream).unwrap();
            unix_http::write_response(&mut stream, 200, "{}").unwrap();
            headers.to_ascii_lowercase()
        });

        let unbound = service_response(&socket, "/health", 1024, Duration::from_secs(5)).unwrap();
        assert_eq!(unbound.status, 200);

        let headers = server.join().unwrap();
        assert!(!headers.contains("x-agent-interface-profile-id:"));
    }

    #[test]
    fn profile_response_returns_err_none_when_peer_disconnects_without_status() {
        let dir = tempfile::tempdir().unwrap();
        let (path, listener) = unix_http::bind_private(dir.path(), "closed.sock").unwrap();
        let socket = path.to_str().unwrap().to_owned();
        let server = thread::spawn(move || {
            let stream =
                unix_http::accept(&listener, Duration::from_secs(5), "closed request").unwrap();
            drop(stream);
        });

        assert!(matches!(
            profile_response(
                &socket,
                "/api/example",
                "0a1b2c3d4e5f",
                None,
                1024,
                Duration::from_secs(2),
            ),
            Err(None)
        ));
        server.join().unwrap();
    }

    #[test]
    fn stream_with_cancel_sends_sse_profile_and_cursor_headers() {
        let dir = tempfile::tempdir().unwrap();
        let (path, listener) = unix_http::bind_private(dir.path(), "sse-hdr.sock").unwrap();
        let socket = path.to_str().unwrap().to_owned();
        let (done_tx, done_rx) = mpsc::channel::<()>();

        let server = thread::spawn(move || {
            let mut stream =
                unix_http::accept(&listener, Duration::from_secs(5), "sse headers").unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let headers = unix_http::read_headers(&mut stream).unwrap();
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: hello\n\n",
                )
                .unwrap();
            stream.flush().unwrap();
            // Keep the peer socket open until the client finishes cancelling.
            let _ = done_rx.recv_timeout(Duration::from_secs(5));
            headers.to_ascii_lowercase()
        });

        let cancel = Cancel::new();
        let mut received = Vec::new();
        let result = stream_with_cancel(
            &socket,
            "/api/stream",
            Some("0a1b2c3d4e5f"),
            Some("cursor-7"),
            Duration::from_secs(5),
            &cancel,
            &mut |chunk| {
                received.extend_from_slice(chunk);
                if received.ends_with(b"\n\n") {
                    cancel.stop();
                }
                true
            },
        );
        let _ = done_tx.send(());
        let headers = server.join().unwrap();

        assert!(result.is_ok());
        assert_eq!(received, b"data: hello\n\n");
        assert!(headers.contains("accept: text/event-stream\r\n"));
        assert!(headers.contains("x-agent-interface-profile-id: 0a1b2c3d4e5f\r\n"));
        assert!(headers.contains("last-event-id: cursor-7\r\n"));
    }

    #[test]
    fn stream_with_cancel_wakes_idle_reader_when_stopped_from_another_thread() {
        let dir = tempfile::tempdir().unwrap();
        let (path, listener) = unix_http::bind_private(dir.path(), "sse-wake.sock").unwrap();
        let socket = path.to_str().unwrap().to_owned();
        let (done_tx, done_rx) = mpsc::channel::<()>();

        let server = thread::spawn(move || {
            let mut stream =
                unix_http::accept(&listener, Duration::from_secs(5), "sse wake").unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let _ = unix_http::read_headers(&mut stream).unwrap();
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: ping\n\n",
                )
                .unwrap();
            stream.flush().unwrap();
            // Hold the connection open so only Cancel::stop() can wake the client before quiet timeout.
            let _ = done_rx.recv_timeout(Duration::from_secs(5));
        });

        let cancel = Cancel::new();
        let stopper = cancel.clone();
        let (event_tx, event_rx) = mpsc::channel::<()>();
        let stop_thread = thread::spawn(move || {
            event_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            // Wait until the stream loop has registered its waker on the idle next-frame poll.
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while stopper.0.waiters.lock().unwrap().entries.is_empty() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "stream never parked on idle frame read"
                );
                thread::yield_now();
            }
            stopper.stop();
        });

        let mut received = Vec::new();
        let mut signaled = false;
        let result = stream_with_cancel(
            &socket,
            "/api/stream",
            Some("0a1b2c3d4e5f"),
            None,
            Duration::from_secs(30),
            &cancel,
            &mut |chunk| {
                received.extend_from_slice(chunk);
                if !signaled && received.ends_with(b"\n\n") {
                    signaled = true;
                    let _ = event_tx.send(());
                }
                true
            },
        );
        let _ = done_tx.send(());
        stop_thread.join().unwrap();
        server.join().unwrap();

        assert!(result.is_ok());
        assert_eq!(received, b"data: ping\n\n");
    }

    #[test]
    fn profile_transfer_streams_pieces_and_enforces_header_and_encoding_rules() {
        let dir = tempfile::tempdir().unwrap();
        let (path, listener) = unix_http::bind_private(dir.path(), "transfer-rules.sock").unwrap();
        let socket = path.to_str().unwrap().to_owned();

        let replies: Vec<Vec<u8>> = vec![
            // 1. Valid GET with identity encoding and Content-Length.
            b"HTTP/1.1 200 OK\r\nContent-Encoding: identity\r\nContent-Length: 10\r\nETag: \"abc\"\r\nConnection: close\r\n\r\nhello"
                .to_vec(),
            // 2. Redirect 302 refused before body.
            b"HTTP/1.1 302 Found\r\nLocation: /other\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                .to_vec(),
            // 3. Non-identity Content-Encoding refused before body.
            b"HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: 5\r\nConnection: close\r\n\r\n12345"
                .to_vec(),
            // 4. Transfer-Encoding on 2xx refused before body.
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n5\r\nhello\r\n0\r\n\r\n"
                .to_vec(),
            // 5. Missing Content-Length on 2xx refused before body.
            b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nhello".to_vec(),
            // 6. Premature EOF before Content-Length bytes -> Incomplete.
            b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\nshort".to_vec(),
            // 7. on_head rejection stops before any body bytes are passed to on_chunk.
            b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello".to_vec(),
            // 8. Oversized error body (> TRANSFER_ERROR_BODY_LIMIT) -> Invalid.
            format!(
                "HTTP/1.1 503 Unavailable\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                TRANSFER_ERROR_BODY_LIMIT + 1,
                "x".repeat(TRANSFER_ERROR_BODY_LIMIT + 1)
            )
            .into_bytes(),
            // 9. HEAD 503 with non-zero Content-Length returns Http with empty body (does not read body).
            b"HTTP/1.1 503 Unavailable\r\nContent-Length: 128\r\nConnection: close\r\n\r\n"
                .to_vec(),
        ];

        let server = thread::spawn(move || {
            let mut request_headers = Vec::new();
            for (index, reply) in replies.into_iter().enumerate() {
                let mut stream =
                    unix_http::accept(&listener, Duration::from_secs(5), "transfer rule").unwrap();
                let headers = unix_http::read_headers(&mut stream).unwrap();
                if index == 0 {
                    request_headers.push(headers.to_ascii_lowercase());
                    stream.write_all(&reply).unwrap();
                    stream.flush().unwrap();
                    thread::sleep(Duration::from_millis(20));
                    stream.write_all(b"world").unwrap();
                    stream.flush().unwrap();
                } else {
                    let _ = stream.write_all(&reply);
                    let _ = stream.flush();
                }
            }
            request_headers
        });

        // 1. Valid streamed GET.
        let mut seen_head = None;
        let mut body = Vec::new();
        let res: Result<(), TransferError<&'static str>> = profile_transfer(
            &socket,
            TransferMethod::Get,
            "/api/documents/44/html",
            "0a1b2c3d4e5f",
            &[("If-Match", "\"abc\"")],
            Duration::from_secs(5),
            None,
            &|| true,
            &mut |head| {
                seen_head = Some(head.clone());
                Ok(())
            },
            &mut |chunk| {
                body.extend_from_slice(chunk);
                Ok(())
            },
        );
        assert!(res.is_ok());
        assert_eq!(body, b"helloworld");
        assert_eq!(seen_head.unwrap().etag.as_deref(), Some("\"abc\""));

        // 2-5. Invalid contract replies refused without calling on_head or on_chunk.
        for case in 0..4 {
            let mut head_called = false;
            let mut chunk_called = false;
            let res: Result<(), TransferError<()>> = profile_transfer(
                &socket,
                TransferMethod::Get,
                "/api/documents/44/html",
                "0a1b2c3d4e5f",
                &[],
                Duration::from_secs(5),
                None,
                &|| true,
                &mut |_| {
                    head_called = true;
                    Ok(())
                },
                &mut |_| {
                    chunk_called = true;
                    Ok(())
                },
            );
            assert!(
                matches!(res, Err(TransferError::Invalid)),
                "case {case} expected Invalid, got {res:?}"
            );
            assert!(!head_called && !chunk_called, "case {case}");
        }

        // 6. Short body -> Incomplete.
        let mut short_body = Vec::new();
        let res: Result<(), TransferError<()>> = profile_transfer(
            &socket,
            TransferMethod::Get,
            "/api/documents/44/html",
            "0a1b2c3d4e5f",
            &[],
            Duration::from_secs(5),
            None,
            &|| true,
            &mut |_| Ok(()),
            &mut |chunk| {
                short_body.extend_from_slice(chunk);
                Ok(())
            },
        );
        assert!(matches!(res, Err(TransferError::Incomplete)));
        assert_eq!(short_body, b"short");

        // 7. on_head rejection returns Callback without invoking on_chunk.
        let mut chunk_called = false;
        let res: Result<(), TransferError<&'static str>> = profile_transfer(
            &socket,
            TransferMethod::Get,
            "/api/documents/44/html",
            "0a1b2c3d4e5f",
            &[],
            Duration::from_secs(5),
            None,
            &|| true,
            &mut |_| Err("wrong-etag"),
            &mut |_| {
                chunk_called = true;
                Ok(())
            },
        );
        assert!(matches!(res, Err(TransferError::Callback("wrong-etag"))));
        assert!(!chunk_called);

        // 8. Oversized error body is refused as Invalid.
        let res: Result<(), TransferError<()>> = profile_transfer(
            &socket,
            TransferMethod::Get,
            "/api/documents/44/html",
            "0a1b2c3d4e5f",
            &[],
            Duration::from_secs(5),
            None,
            &|| true,
            &mut |_| Ok(()),
            &mut |_| Ok(()),
        );
        assert!(matches!(res, Err(TransferError::Invalid)));

        // 9. HEAD error returns Http with empty body even when Content-Length is non-zero.
        let res: Result<(), TransferError<()>> = profile_transfer(
            &socket,
            TransferMethod::Head,
            "/api/documents/44/media/abc",
            "0a1b2c3d4e5f",
            &[],
            Duration::from_secs(5),
            None,
            &|| true,
            &mut |_| Ok(()),
            &mut |_| Ok(()),
        );
        assert!(matches!(
            res,
            Err(TransferError::Http { head, body }) if head.status == 503 && body.is_empty()
        ));

        let headers = server.join().unwrap();
        assert!(headers[0].contains("accept-encoding: identity\r\n"));
        assert!(headers[0].contains("x-agent-interface-profile-id: 0a1b2c3d4e5f\r\n"));
        assert!(headers[0].contains("if-match: \"abc\"\r\n"));
    }

    #[test]
    fn profile_transfer_stall_guard_resets_on_progress_and_cancel_and_live_stop_promptly() {
        let dir = tempfile::tempdir().unwrap();
        let (path, listener) = unix_http::bind_private(dir.path(), "transfer-stall.sock").unwrap();
        let socket = path.to_str().unwrap().to_owned();
        let (hold_tx, hold_rx) = mpsc::channel::<()>();
        let (slow_tx, slow_rx) = mpsc::channel::<()>();

        let server = thread::spawn(move || {
            // 1. Steady progress across 5 intervals totaling > 1 s stall_timeout succeeds.
            {
                let mut stream =
                    unix_http::accept(&listener, Duration::from_secs(5), "progress").unwrap();
                let _ = unix_http::read_headers(&mut stream).unwrap();
                stream
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\n")
                    .unwrap();
                for byte in [b"a", b"b", b"c", b"d", b"e"] {
                    thread::sleep(Duration::from_millis(250));
                    stream.write_all(byte).unwrap();
                    stream.flush().unwrap();
                }
            }
            // 2. Slow consumer pausing longer than the stall guard still receives remaining bytes.
            {
                let mut stream =
                    unix_http::accept(&listener, Duration::from_secs(5), "slow-consumer").unwrap();
                let _ = unix_http::read_headers(&mut stream).unwrap();
                stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nab",
                    )
                    .unwrap();
                stream.flush().unwrap();
                slow_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                stream.write_all(b"cd").unwrap();
                stream.flush().unwrap();
            }
            // 3. Stalled mid-body hits Stalled.
            {
                let mut stream =
                    unix_http::accept(&listener, Duration::from_secs(5), "stall").unwrap();
                let _ = unix_http::read_headers(&mut stream).unwrap();
                stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\nhi",
                    )
                    .unwrap();
                stream.flush().unwrap();
                let _ = hold_rx.recv_timeout(Duration::from_secs(5));
            }
            // 4. live() turning false stops waiting promptly.
            {
                let mut stream =
                    unix_http::accept(&listener, Duration::from_secs(5), "live-stop").unwrap();
                let _ = unix_http::read_headers(&mut stream).unwrap();
                let _ = hold_rx.recv_timeout(Duration::from_secs(5));
            }
        });

        // 1. 5 x 250ms = 1.25s total > 1s stall_timeout: succeeds because bytes keep arriving.
        let mut out = Vec::new();
        let res: Result<(), TransferError<()>> = profile_transfer(
            &socket,
            TransferMethod::Get,
            "/slow-but-moving",
            "0a1b2c3d4e5f",
            &[],
            Duration::from_secs(1),
            None,
            &|| true,
            &mut |_| Ok(()),
            &mut |chunk| {
                out.extend_from_slice(chunk);
                Ok(())
            },
        );
        assert!(res.is_ok());
        assert_eq!(out, b"abcde");

        // 2. Consumer pauses 1.5 s (> 1 s stall guard) on the first chunk; stall clock
        // restarts after on_chunk returns, so the remaining bytes still arrive.
        let mut slow_out = Vec::new();
        let mut paused = false;
        let res: Result<(), TransferError<()>> = profile_transfer(
            &socket,
            TransferMethod::Get,
            "/slow-consumer",
            "0a1b2c3d4e5f",
            &[],
            Duration::from_secs(1),
            None,
            &|| true,
            &mut |_| Ok(()),
            &mut |chunk| {
                slow_out.extend_from_slice(chunk);
                if !paused {
                    paused = true;
                    thread::sleep(Duration::from_millis(1500));
                    let _ = slow_tx.send(());
                }
                Ok(())
            },
        );
        assert!(res.is_ok());
        assert_eq!(slow_out, b"abcd");

        // 3. Stalled mid-body returns Stalled.
        let res: Result<(), TransferError<()>> = profile_transfer(
            &socket,
            TransferMethod::Get,
            "/stalled",
            "0a1b2c3d4e5f",
            &[],
            Duration::from_millis(100),
            None,
            &|| true,
            &mut |_| Ok(()),
            &mut |_| Ok(()),
        );
        assert!(matches!(res, Err(TransferError::Stalled)));
        let _ = hold_tx.send(());

        // 4. live() turning false stops without waiting for the 30s stall timeout.
        let live = Arc::new(AtomicBool::new(true));
        let stop_live = Arc::clone(&live);
        let flipper = thread::spawn(move || {
            thread::sleep(Duration::from_millis(50));
            stop_live.store(false, Ordering::Release);
        });
        let started = std::time::Instant::now();
        let res: Result<(), TransferError<()>> = profile_transfer(
            &socket,
            TransferMethod::Get,
            "/live-stopped",
            "0a1b2c3d4e5f",
            &[],
            Duration::from_secs(30),
            None,
            &|| live.load(Ordering::Acquire),
            &mut |_| Ok(()),
            &mut |_| Ok(()),
        );
        flipper.join().unwrap();
        let _ = hold_tx.send(());
        server.join().unwrap();
        assert!(matches!(res, Err(TransferError::Cancelled)));
        assert!(started.elapsed() < Duration::from_secs(3));
    }
}
