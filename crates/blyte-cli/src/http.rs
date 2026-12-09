use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_BODY_BYTES: usize = 1024 * 1024;
const MAX_ATTACHMENT_BODY_BYTES: usize = crate::attachments::MAX_ATTACHMENT_BYTES;
const ATTACHMENT_UPLOAD_PATH: &str = "/api/session/attachments";
const READ_TIMEOUT: Duration = Duration::from_secs(10);
const KEEP_ALIVE_IDLE_TIMEOUT: Duration = Duration::from_secs(20);
const KEEP_ALIVE_MAX_REQUESTS: usize = 1000;
const ACCEPT_POLL_TIMEOUT_MS: i32 = 100;
const PROXY_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const PROXY_WRITE_TIMEOUT: Duration = Duration::from_secs(10);
const PROXY_READ_TIMEOUT: Duration = Duration::from_secs(35);
const PROXY_SSE_HEAD_TIMEOUT: Duration = Duration::from_secs(10);
const PROXY_SSE_POLL_SLICE: Duration = Duration::from_millis(100);
const PROXY_MAX_HEADER_BYTES: usize = 64 * 1024;
const PROXY_MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub query: Vec<(String, String)>,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct Response {
    pub status: u16,
    pub content_type: &'static str,
    pub body: Vec<u8>,
    pub headers: Vec<(String, String)>,
}

/// Callback that drives a long-lived SSE connection after the HTTP headers are sent.
pub type SseStreamFn = Box<dyn FnOnce(&mut TcpStream, &AtomicBool) + Send>;

/// Result of handling an HTTP request: either a normal buffered [`Response`] or a long-lived
/// server-sent event stream written directly to the connection until the client disconnects or
/// the server begins shutting down.
pub enum HandledResponse {
    Buffered(Response),
    Sse(SseStreamFn),
}

impl From<Response> for HandledResponse {
    fn from(response: Response) -> Self {
        Self::Buffered(response)
    }
}

impl Request {
    pub fn query_value(&self, name: &str) -> Option<&str> {
        self.query
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    pub fn header_values<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.headers
            .iter()
            .filter(move |(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// Returns `true` when the client's `Accept-Encoding` header permits `gzip`.
    pub fn accepts_gzip(&self) -> bool {
        for header in self.header_values("Accept-Encoding") {
            for item in header.split(',') {
                let mut parts = item.split(';');
                let Some(encoding) = parts.next() else {
                    continue;
                };
                if !encoding.trim().eq_ignore_ascii_case("gzip") {
                    continue;
                }
                let mut rejected = false;
                for param in parts {
                    if let Some((k, v)) = param.split_once('=') {
                        if k.trim().eq_ignore_ascii_case("q") {
                            if let Ok(q) = v.trim().parse::<f32>() {
                                if q <= 0.0 {
                                    rejected = true;
                                }
                            }
                        }
                    }
                }
                if !rejected {
                    return true;
                }
            }
        }
        false
    }
}

/// Compresses `data` into a standard gzip byte stream.
pub fn gzip_bytes(data: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder
        .write_all(data)
        .expect("gzip compression into Vec succeeds");
    encoder
        .finish()
        .expect("gzip compression finalization succeeds")
}

impl Response {
    pub fn json(status: u16, value: &serde_json::Value) -> Response {
        Response {
            status,
            content_type: "application/json",
            body: serde_json::to_vec(value).expect("a JSON value serialises"),
            headers: Vec::new(),
        }
    }

    pub fn text(status: u16, body: &str) -> Response {
        Response {
            status,
            content_type: "text/plain; charset=utf-8",
            body: body.as_bytes().to_vec(),
            headers: Vec::new(),
        }
    }

    pub fn html(body: Vec<u8>) -> Response {
        Response {
            status: 200,
            content_type: "text/html; charset=utf-8",
            body,
            headers: Vec::new(),
        }
    }

    pub fn bytes(status: u16, content_type: &'static str, body: Vec<u8>) -> Response {
        Response {
            status,
            content_type,
            body,
            headers: Vec::new(),
        }
    }

    /// Appends a custom HTTP response header.
    pub fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }
}

#[cfg(unix)]
struct WakePipe {
    read_fd: libc::c_int,
    writer: Arc<WakeWriter>,
}

#[cfg(unix)]
struct WakeWriter {
    write_fd: libc::c_int,
}

#[cfg(unix)]
impl WakePipe {
    fn new() -> std::io::Result<Self> {
        let mut fds = [0 as libc::c_int; 2];
        let rc = unsafe { libc::pipe(fds.as_mut_ptr()) };
        if rc != 0 {
            return Err(std::io::Error::last_os_error());
        }
        for fd in fds {
            unsafe {
                let flags = libc::fcntl(fd, libc::F_GETFL);
                if flags >= 0 {
                    libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
                }
                let fd_flags = libc::fcntl(fd, libc::F_GETFD);
                if fd_flags >= 0 {
                    libc::fcntl(fd, libc::F_SETFD, fd_flags | libc::FD_CLOEXEC);
                }
            }
        }
        Ok(Self {
            read_fd: fds[0],
            writer: Arc::new(WakeWriter { write_fd: fds[1] }),
        })
    }

    fn drain(&self) {
        let mut buf = [0u8; 64];
        loop {
            let n = unsafe {
                libc::read(
                    self.read_fd,
                    buf.as_mut_ptr().cast::<libc::c_void>(),
                    buf.len(),
                )
            };
            if n <= 0 {
                break;
            }
        }
    }
}

#[cfg(unix)]
impl Drop for WakePipe {
    fn drop(&mut self) {
        unsafe {
            libc::close(self.read_fd);
        }
    }
}

#[cfg(unix)]
impl WakeWriter {
    fn wake(&self) {
        let byte: u8 = 1;
        unsafe {
            let _ = libc::write(
                self.write_fd,
                (&byte as *const u8).cast::<libc::c_void>(),
                1,
            );
        }
    }
}

#[cfg(unix)]
impl Drop for WakeWriter {
    fn drop(&mut self) {
        unsafe {
            libc::close(self.write_fd);
        }
    }
}

#[cfg(not(unix))]
struct WakeWriter;

#[cfg(not(unix))]
impl WakeWriter {
    fn wake(&self) {}
}

pub fn serve_until<F, S>(listener: TcpListener, should_stop: S, handler: F) -> std::io::Result<()>
where
    F: Fn(&Request) -> Response + Send + Sync + 'static,
    S: Fn() -> bool,
{
    serve_until_with_timeouts(
        listener,
        should_stop,
        handler,
        READ_TIMEOUT,
        KEEP_ALIVE_IDLE_TIMEOUT,
    )
}

pub fn serve_until_handled<F, S>(
    listener: TcpListener,
    should_stop: S,
    handler: F,
) -> std::io::Result<()>
where
    F: Fn(&Request) -> HandledResponse + Send + Sync + 'static,
    S: Fn() -> bool,
{
    serve_until_handled_with_timeouts(
        listener,
        should_stop,
        handler,
        READ_TIMEOUT,
        KEEP_ALIVE_IDLE_TIMEOUT,
    )
}

pub fn serve_until_with_timeouts<F, S>(
    listener: TcpListener,
    should_stop: S,
    handler: F,
    read_timeout: Duration,
    keep_alive_idle_timeout: Duration,
) -> std::io::Result<()>
where
    F: Fn(&Request) -> Response + Send + Sync + 'static,
    S: Fn() -> bool,
{
    serve_until_handled_with_timeouts(
        listener,
        should_stop,
        move |req| HandledResponse::Buffered(handler(req)),
        read_timeout,
        keep_alive_idle_timeout,
    )
}

pub fn serve_until_handled_with_timeouts<F, S>(
    listener: TcpListener,
    should_stop: S,
    handler: F,
    read_timeout: Duration,
    keep_alive_idle_timeout: Duration,
) -> std::io::Result<()>
where
    F: Fn(&Request) -> HandledResponse + Send + Sync + 'static,
    S: Fn() -> bool,
{
    let port = listener.local_addr()?.port();
    listener.set_nonblocking(true)?;
    let handler = Arc::new(handler);
    let stopping = Arc::new(AtomicBool::new(false));

    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        let wake_pipe = WakePipe::new()?;
        let listener_fd = listener.as_raw_fd();
        let result = loop {
            if should_stop() {
                break Ok(());
            }
            loop {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_nodelay(true);
                        let handler = Arc::downgrade(&handler);
                        let wake = Arc::clone(&wake_pipe.writer);
                        let stopping = Arc::clone(&stopping);
                        std::thread::spawn(move || {
                            handle_connection(
                                stream,
                                port,
                                &handler,
                                &wake,
                                &stopping,
                                read_timeout,
                                keep_alive_idle_timeout,
                            );
                        });
                    }
                    Err(err) if err.kind() == ErrorKind::WouldBlock => break,
                    Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                    Err(err) => {
                        stopping.store(true, Ordering::Release);
                        return Err(err);
                    }
                }
            }
            if should_stop() {
                break Ok(());
            }
            let mut pfds = [
                libc::pollfd {
                    fd: listener_fd,
                    events: libc::POLLIN,
                    revents: 0,
                },
                libc::pollfd {
                    fd: wake_pipe.read_fd,
                    events: libc::POLLIN,
                    revents: 0,
                },
            ];
            let rc = unsafe { libc::poll(pfds.as_mut_ptr(), 2, ACCEPT_POLL_TIMEOUT_MS) };
            if rc < 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() == ErrorKind::Interrupted {
                    continue;
                }
                break Err(err);
            }
            if pfds[1].revents & libc::POLLIN != 0 {
                wake_pipe.drain();
            }
        };
        stopping.store(true, Ordering::Release);
        result
    }

    #[cfg(not(unix))]
    {
        let wake = Arc::new(WakeWriter);
        let result = loop {
            if should_stop() {
                break Ok(());
            }
            match listener.accept() {
                Ok((stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_nodelay(true);
                    let handler = Arc::downgrade(&handler);
                    let wake = Arc::clone(&wake);
                    let stopping = Arc::clone(&stopping);
                    std::thread::spawn(move || {
                        handle_connection(
                            stream,
                            port,
                            &handler,
                            &wake,
                            &stopping,
                            read_timeout,
                            keep_alive_idle_timeout,
                        );
                    });
                }
                Err(err) if err.kind() == ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                Err(err) => break Err(err),
            }
        };
        stopping.store(true, Ordering::Release);
        result
    }
}

/// Returns `true` when the remote peer has closed or reset the TCP connection.
pub fn is_peer_closed(stream: &TcpStream) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        let fd = stream.as_raw_fd();
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN | libc::POLLHUP | libc::POLLERR,
            revents: 0,
        };
        let rc = unsafe { libc::poll(&mut pfd, 1, 0) };
        if rc <= 0 {
            return false;
        }
        if pfd.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
            return true;
        }
        if pfd.revents & libc::POLLIN != 0 {
            let mut byte = [0u8; 1];
            let n = unsafe {
                libc::recv(
                    fd,
                    byte.as_mut_ptr().cast(),
                    1,
                    libc::MSG_PEEK | libc::MSG_DONTWAIT,
                )
            };
            return n == 0;
        }
        false
    }
    #[cfg(not(unix))]
    {
        let _ = stream;
        false
    }
}

fn write_sse_headers(stream: &mut TcpStream) -> bool {
    let head = concat!(
        "HTTP/1.1 200 OK\r\n",
        "Content-Type: text/event-stream\r\n",
        "Cache-Control: no-cache\r\n",
        "X-Accel-Buffering: no\r\n",
        "Connection: close\r\n",
        "\r\n",
    );
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    stream.write_all(head.as_bytes()).is_ok() && stream.flush().is_ok()
}

fn is_shutdown_path(request: &Request) -> bool {
    request.method == "POST"
        && (request.path == "/api/reload" || request.path == "/api/session/stop")
}

fn handle_connection<F>(
    mut stream: TcpStream,
    port: u16,
    handler: &Weak<F>,
    wake: &WakeWriter,
    stopping: &AtomicBool,
    read_timeout: Duration,
    keep_alive_idle_timeout: Duration,
) where
    F: Fn(&Request) -> HandledResponse,
{
    let mut pending = Vec::new();
    let mut handled: usize = 0;

    loop {
        let idle_timeout = if handled == 0 {
            read_timeout
        } else {
            keep_alive_idle_timeout
        };
        let _ = stream.set_read_timeout(Some(idle_timeout));

        let parsed = match read_request(&mut stream, port, &mut pending, handled > 0, read_timeout)
        {
            Ok(Some(parsed)) => parsed,
            Ok(None) => return,
            Err(err_response) => {
                let _ = write_response(&mut stream, err_response, false, keep_alive_idle_timeout);
                return;
            }
        };

        let Some(handler_arc) = handler.upgrade() else {
            return;
        };

        handled += 1;
        let shutdown_trigger = is_shutdown_path(&parsed.request);

        let (handled_response, panicked) =
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                handler_arc(&parsed.request)
            })) {
                Ok(resp) => (resp, false),
                Err(_) => (
                    HandledResponse::Buffered(Response::text(500, "internal error")),
                    true,
                ),
            };
        drop(handler_arc);

        match handled_response {
            HandledResponse::Buffered(response) => {
                let keep_alive = parsed.keep_alive
                    && !panicked
                    && !shutdown_trigger
                    && handled < KEEP_ALIVE_MAX_REQUESTS
                    && !stopping.load(Ordering::Acquire);

                let wrote_ok =
                    write_response(&mut stream, response, keep_alive, keep_alive_idle_timeout);
                if shutdown_trigger {
                    wake.wake();
                }
                if !keep_alive || !wrote_ok {
                    return;
                }
            }
            HandledResponse::Sse(stream_fn) => {
                if write_sse_headers(&mut stream) {
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        stream_fn(&mut stream, stopping);
                    }));
                }
                let _ = stream.shutdown(Shutdown::Write);
                return;
            }
        }
    }
}

struct ParsedRequest {
    request: Request,
    keep_alive: bool,
}

fn read_request(
    stream: &mut TcpStream,
    port: u16,
    pending: &mut Vec<u8>,
    is_keep_alive_next: bool,
    read_timeout: Duration,
) -> Result<Option<ParsedRequest>, Response> {
    let Some(head_bytes) = read_head(stream, pending, is_keep_alive_next, read_timeout)? else {
        return Ok(None);
    };

    let head = std::str::from_utf8(&head_bytes)
        .map_err(|_| Response::text(400, "request headers are not valid UTF-8"))?;

    let mut lines = head.split("\r\n");
    let request_line = lines
        .next()
        .ok_or_else(|| Response::text(400, "missing request line"))?;

    let (method, target, is_http_1_1) = parse_request_line(request_line)?;
    let (path, query) = parse_target(target)?;

    let mut headers: Vec<(String, String)> = Vec::new();
    let mut host_values: Vec<&str> = Vec::new();
    let mut origin_values: Vec<&str> = Vec::new();
    let mut content_length_values: Vec<&str> = Vec::new();
    let mut connection_close = false;
    let mut connection_keep_alive = false;

    for line in lines {
        if line.contains('\r') || line.contains('\n') {
            return Err(Response::text(400, "malformed header line"));
        }
        let (name, value) = line
            .split_once(':')
            .ok_or_else(|| Response::text(400, "malformed header line"))?;
        if name.is_empty() || !name.bytes().all(is_header_name_char) {
            return Err(Response::text(400, "malformed header name"));
        }
        let value = value.trim_matches(|c| c == ' ' || c == '\t');
        headers.push((name.to_string(), value.to_string()));
        if name.eq_ignore_ascii_case("host") {
            host_values.push(value);
        } else if name.eq_ignore_ascii_case("origin") {
            origin_values.push(value);
        } else if name.eq_ignore_ascii_case("content-length") {
            content_length_values.push(value);
        } else if name.eq_ignore_ascii_case("connection") {
            for token in value.split(',') {
                let token = token.trim();
                if token.eq_ignore_ascii_case("close") {
                    connection_close = true;
                } else if token.eq_ignore_ascii_case("keep-alive") {
                    connection_keep_alive = true;
                }
            }
        }
    }

    if method != "GET" && method != "POST" && method != "DELETE" {
        return Err(Response::text(405, "method not allowed"));
    }

    match host_values.as_slice() {
        [] => return Err(Response::text(403, "missing Host header")),
        [host] => {
            if !is_allowed_host(host) {
                return Err(Response::text(403, "forbidden Host header"));
            }
        }
        _ => return Err(Response::text(400, "duplicate Host header")),
    }

    if method == "POST" || method == "DELETE" {
        for origin in &origin_values {
            if !is_allowed_origin(origin, port) {
                return Err(Response::text(403, "forbidden Origin header"));
            }
        }
    }

    let is_attachment_upload = method == "POST"
        && (path == ATTACHMENT_UPLOAD_PATH
            || (path.starts_with("/api/proxy/") && path.ends_with("/api/session/attachments")));
    let upload_name = if is_attachment_upload {
        query
            .iter()
            .find(|(k, _)| k == "name")
            .map(|(_, v)| v.trim())
            .filter(|v| !v.is_empty())
    } else {
        None
    };

    let content_length = match content_length_values.as_slice() {
        [] => {
            if method == "POST" {
                return Err(Response::text(411, "missing Content-Length header"));
            }
            0
        }
        [raw_len] => parse_content_length(raw_len, is_attachment_upload, upload_name)?,
        _ => return Err(Response::text(400, "duplicate Content-Length header")),
    };

    let body = read_body(stream, pending, content_length)?;
    let keep_alive = if is_http_1_1 {
        !connection_close
    } else {
        connection_keep_alive && !connection_close
    };

    Ok(Some(ParsedRequest {
        request: Request {
            method: method.to_string(),
            path,
            query,
            headers,
            body,
        },
        keep_alive,
    }))
}

fn read_head(
    stream: &mut TcpStream,
    pending: &mut Vec<u8>,
    is_keep_alive_next: bool,
    read_timeout: Duration,
) -> Result<Option<Vec<u8>>, Response> {
    let mut tmp = [0u8; 4096];
    let mut switched_timeout = !is_keep_alive_next;
    let head_end = loop {
        if let Some(pos) = find_header_end(pending) {
            if pos > MAX_HEADER_BYTES {
                return Err(Response::text(400, "request headers exceed 16 KiB"));
            }
            break pos;
        }
        if pending.len() >= MAX_HEADER_BYTES + 4 {
            return Err(Response::text(400, "request headers exceed 16 KiB"));
        }
        if !switched_timeout && !pending.is_empty() {
            let _ = stream.set_read_timeout(Some(read_timeout));
            switched_timeout = true;
        }
        match stream.read(&mut tmp) {
            Ok(0) => {
                if pending.is_empty() {
                    return Ok(None);
                }
                return Err(Response::text(400, "incomplete HTTP request"));
            }
            Ok(n) => pending.extend_from_slice(&tmp[..n]),
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err)
                if err.kind() == ErrorKind::TimedOut || err.kind() == ErrorKind::WouldBlock =>
            {
                if pending.is_empty() {
                    return Ok(None);
                }
                return Err(Response::text(400, "timed out reading request headers"));
            }
            Err(_) => return Ok(None),
        }
    };

    if !switched_timeout {
        let _ = stream.set_read_timeout(Some(read_timeout));
    }

    let head = pending[..head_end].to_vec();
    pending.drain(..head_end + 4);
    Ok(Some(head))
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|window| window == b"\r\n\r\n")
}

fn parse_request_line(line: &str) -> Result<(&str, &str, bool), Response> {
    if line.is_empty() || line.contains('\r') || line.contains('\n') {
        return Err(Response::text(400, "malformed request line"));
    }
    let mut parts = line.split(' ');
    let method = parts
        .next()
        .filter(|s| !s.is_empty() && s.bytes().all(is_header_name_char))
        .ok_or_else(|| Response::text(400, "malformed request line"))?;
    let target = parts
        .next()
        .filter(|s| s.starts_with('/') && !s.bytes().any(|b| b < 0x21 || b == 0x7f))
        .ok_or_else(|| Response::text(400, "malformed request line"))?;
    let version = parts
        .next()
        .filter(|s| *s == "HTTP/1.1" || *s == "HTTP/1.0")
        .ok_or_else(|| Response::text(400, "malformed request line"))?;
    if parts.next().is_some() {
        return Err(Response::text(400, "malformed request line"));
    }
    Ok((method, target, version == "HTTP/1.1"))
}

fn parse_target(target: &str) -> Result<(String, Vec<(String, String)>), Response> {
    let (raw_path, raw_query) = match target.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (target, None),
    };
    let path = percent_decode(raw_path, false)?;
    let mut query = Vec::new();
    if let Some(q) = raw_query {
        if !q.is_empty() {
            for pair in q.split('&') {
                if pair.is_empty() {
                    continue;
                }
                let (raw_key, raw_value) = match pair.split_once('=') {
                    Some((k, v)) => (k, v),
                    None => (pair, ""),
                };
                let key = percent_decode(raw_key, true)?;
                let value = percent_decode(raw_value, true)?;
                query.push((key, value));
            }
        }
    }
    Ok((path, query))
}

fn percent_decode(input: &str, plus_as_space: bool) -> Result<String, Response> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                if i + 2 >= bytes.len() {
                    return Err(Response::text(400, "invalid percent escape"));
                }
                let hi = hex_value(bytes[i + 1])
                    .ok_or_else(|| Response::text(400, "invalid percent escape"))?;
                let lo = hex_value(bytes[i + 2])
                    .ok_or_else(|| Response::text(400, "invalid percent escape"))?;
                out.push((hi << 4) | lo);
                i += 3;
            }
            b'+' if plus_as_space => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).map_err(|_| Response::text(400, "invalid UTF-8 in percent escape"))
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn is_header_name_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

fn is_valid_port(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) && s.parse::<u16>().is_ok()
}

fn is_allowed_host(raw: &str) -> bool {
    let value = raw.trim();
    if let Some(rest) = value.strip_prefix("[::1]") {
        return rest.is_empty() || rest.strip_prefix(':').is_some_and(is_valid_port);
    }
    let (host, port) = match value.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (value, None),
    };
    if let Some(p) = port {
        if !is_valid_port(p) {
            return false;
        }
    }
    host == "127.0.0.1" || host.eq_ignore_ascii_case("localhost")
}

fn is_allowed_origin(raw: &str, port: u16) -> bool {
    let value = raw.trim();
    let Some(rest) = value.strip_prefix("http://") else {
        return false;
    };
    let suffix = format!(":{port}");
    let Some(host) = rest.strip_suffix(&suffix) else {
        return false;
    };
    host == "127.0.0.1" || host.eq_ignore_ascii_case("localhost") || host == "[::1]"
}

fn too_large_response(is_attachment_upload: bool, upload_name: Option<&str>) -> Response {
    if is_attachment_upload {
        match upload_name {
            Some(name) => Response::text(
                413,
                &format!("{name} is larger than the 10 MiB limit for one file"),
            ),
            None => Response::text(413, "file is larger than the 10 MiB limit for one file"),
        }
    } else {
        Response::text(413, "request body exceeds 1 MiB")
    }
}

fn parse_content_length(
    raw: &str,
    is_attachment_upload: bool,
    upload_name: Option<&str>,
) -> Result<usize, Response> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return Err(Response::text(400, "invalid Content-Length header"));
    }
    let max_bytes = if is_attachment_upload {
        MAX_ATTACHMENT_BODY_BYTES
    } else {
        MAX_BODY_BYTES
    };
    let len = match trimmed.parse::<usize>() {
        Ok(n) => n,
        Err(_) => return Err(too_large_response(is_attachment_upload, upload_name)),
    };
    if len > max_bytes {
        return Err(too_large_response(is_attachment_upload, upload_name));
    }
    Ok(len)
}

fn read_body(
    stream: &mut TcpStream,
    pending: &mut Vec<u8>,
    content_length: usize,
) -> Result<Vec<u8>, Response> {
    if content_length == 0 {
        return Ok(Vec::new());
    }
    if pending.len() >= content_length {
        let body = pending[..content_length].to_vec();
        pending.drain(..content_length);
        return Ok(body);
    }
    let mut body = Vec::with_capacity(content_length);
    body.extend_from_slice(pending);
    pending.clear();
    let mut tmp = [0u8; 8192];
    while body.len() < content_length {
        let want = (content_length - body.len()).min(tmp.len());
        match stream.read(&mut tmp[..want]) {
            Ok(0) => {
                return Err(Response::text(
                    400,
                    "request body shorter than Content-Length",
                ));
            }
            Ok(n) => body.extend_from_slice(&tmp[..n]),
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err)
                if err.kind() == ErrorKind::TimedOut || err.kind() == ErrorKind::WouldBlock =>
            {
                return Err(Response::text(400, "timed out reading request body"));
            }
            Err(_) => {
                return Err(Response::text(400, "failed reading request body"));
            }
        }
    }
    Ok(body)
}

fn reason_phrase(status: u16) -> Option<&'static str> {
    match status {
        200 => Some("OK"),
        201 => Some("Created"),
        202 => Some("Accepted"),
        204 => Some("No Content"),
        304 => Some("Not Modified"),
        400 => Some("Bad Request"),
        401 => Some("Unauthorized"),
        403 => Some("Forbidden"),
        404 => Some("Not Found"),
        405 => Some("Method Not Allowed"),
        408 => Some("Request Timeout"),
        409 => Some("Conflict"),
        411 => Some("Length Required"),
        413 => Some("Payload Too Large"),
        415 => Some("Unsupported Media Type"),
        422 => Some("Unprocessable Entity"),
        429 => Some("Too Many Requests"),
        500 => Some("Internal Server Error"),
        502 => Some("Bad Gateway"),
        503 => Some("Service Unavailable"),
        504 => Some("Gateway Timeout"),
        _ => None,
    }
}

fn write_response(
    stream: &mut TcpStream,
    response: Response,
    keep_alive: bool,
    keep_alive_idle_timeout: Duration,
) -> bool {
    let response = match reason_phrase(response.status) {
        Some(_) => response,
        None => Response::text(500, "internal error"),
    };
    let reason = reason_phrase(response.status).unwrap_or("Internal Server Error");
    let has_cache_control = response
        .headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("cache-control"));
    let has_content_type = response
        .headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("content-type"));
    let mut header = if keep_alive {
        format!(
            "HTTP/1.1 {} {}\r\nContent-Length: {}\r\nConnection: keep-alive\r\nKeep-Alive: timeout={}, max={}\r\n",
            response.status,
            reason,
            response.body.len(),
            keep_alive_idle_timeout.as_secs(),
            KEEP_ALIVE_MAX_REQUESTS
        )
    } else {
        format!(
            "HTTP/1.1 {} {}\r\nContent-Length: {}\r\nConnection: close\r\n",
            response.status,
            reason,
            response.body.len()
        )
    };
    if !has_content_type {
        header.push_str("Content-Type: ");
        header.push_str(response.content_type);
        header.push_str("\r\n");
    }
    if !has_cache_control {
        header.push_str("Cache-Control: no-store\r\n");
    }
    for (name, value) in &response.headers {
        header.push_str(name);
        header.push_str(": ");
        header.push_str(value);
        header.push_str("\r\n");
    }
    header.push_str("\r\n");
    let ok = stream.write_all(header.as_bytes()).is_ok()
        && stream.write_all(&response.body).is_ok()
        && stream.flush().is_ok();
    if !keep_alive {
        let _ = stream.shutdown(Shutdown::Write);
    }
    ok
}

struct UpstreamHead {
    status: u16,
    content_type: String,
    content_length: Option<usize>,
    chunked: bool,
    body_prefix: Vec<u8>,
}

/// Forwards a buffered HTTP request strictly to `127.0.0.1:<port>` and returns the upstream response.
pub fn proxy_loopback_buffered(
    port: u16,
    method: &str,
    target: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> Result<Response, String> {
    let mut upstream = connect_loopback(port)?;
    send_upstream_request(&mut upstream, port, method, target, headers, body)?;
    let deadline = Instant::now() + PROXY_READ_TIMEOUT;
    let head = read_upstream_head(&mut upstream, deadline)?;
    let resp_body = read_upstream_body(&mut upstream, &head, deadline, PROXY_MAX_RESPONSE_BYTES)?;
    Ok(upstream_to_response(
        head.status,
        &head.content_type,
        resp_body,
    ))
}

/// Forwards an SSE `GET` request strictly to `127.0.0.1:<port>` and streams chunks incrementally.
pub fn proxy_loopback_sse(
    port: u16,
    target: &str,
    headers: &[(&str, &str)],
) -> Result<HandledResponse, String> {
    let mut upstream = connect_loopback(port)?;
    send_upstream_request(&mut upstream, port, "GET", target, headers, &[])?;
    let deadline = Instant::now() + PROXY_SSE_HEAD_TIMEOUT;
    let head = read_upstream_head(&mut upstream, deadline)?;
    if head.status != 200 {
        let resp_body =
            read_upstream_body(&mut upstream, &head, deadline, PROXY_MAX_RESPONSE_BYTES)?;
        return Ok(HandledResponse::Buffered(upstream_to_response(
            head.status,
            &head.content_type,
            resp_body,
        )));
    }
    let body_prefix = head.body_prefix;
    let chunked = head.chunked;
    Ok(HandledResponse::Sse(Box::new(
        move |client_stream, stopping| {
            stream_upstream_sse(upstream, body_prefix, chunked, client_stream, stopping);
        },
    )))
}

fn connect_loopback(port: u16) -> Result<TcpStream, String> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let stream = TcpStream::connect_timeout(&addr, PROXY_CONNECT_TIMEOUT).map_err(|err| {
        if err.kind() == ErrorKind::ConnectionRefused {
            format!("upstream surface refused connection on 127.0.0.1:{port}")
        } else {
            format!("failed to connect to upstream surface on 127.0.0.1:{port}: {err}")
        }
    })?;
    let _ = stream.set_nodelay(true);
    Ok(stream)
}

fn send_upstream_request(
    stream: &mut TcpStream,
    port: u16,
    method: &str,
    target: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> Result<(), String> {
    let _ = stream.set_write_timeout(Some(PROXY_WRITE_TIMEOUT));
    let mut head =
        format!("{method} {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n");
    for (name, value) in headers {
        head.push_str(name);
        head.push_str(": ");
        head.push_str(value);
        head.push_str("\r\n");
    }
    if method == "POST" || !body.is_empty() {
        head.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    head.push_str("\r\n");
    stream
        .write_all(head.as_bytes())
        .map_err(|err| format!("failed to send request headers to upstream surface: {err}"))?;
    if !body.is_empty() {
        stream
            .write_all(body)
            .map_err(|err| format!("failed to send request body to upstream surface: {err}"))?;
    }
    stream
        .flush()
        .map_err(|err| format!("failed to flush request to upstream surface: {err}"))?;
    Ok(())
}

fn read_upstream_head(stream: &mut TcpStream, deadline: Instant) -> Result<UpstreamHead, String> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let head_end = loop {
        if let Some(pos) = find_header_end(&buf) {
            if pos > PROXY_MAX_HEADER_BYTES {
                return Err("upstream surface response headers exceed 64 KiB".to_string());
            }
            break pos;
        }
        if buf.len() >= PROXY_MAX_HEADER_BYTES + 4 {
            return Err("upstream surface response headers exceed 64 KiB".to_string());
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("timed out waiting for upstream surface response headers".to_string());
        }
        let _ = stream.set_read_timeout(Some(remaining));
        match stream.read(&mut tmp) {
            Ok(0) => {
                return Err("upstream surface closed connection before sending headers".to_string());
            }
            Ok(n) => buf.extend_from_slice(&tmp[..n]),
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err)
                if err.kind() == ErrorKind::TimedOut || err.kind() == ErrorKind::WouldBlock =>
            {
                return Err("timed out waiting for upstream surface response headers".to_string());
            }
            Err(err) => {
                return Err(format!(
                    "failed reading upstream surface response headers: {err}"
                ));
            }
        }
    };

    let head = std::str::from_utf8(&buf[..head_end])
        .map_err(|_| "upstream surface returned non-UTF-8 response headers".to_string())?;
    let body_prefix = buf[head_end + 4..].to_vec();

    let mut lines = head.split("\r\n");
    let status_line = lines
        .next()
        .ok_or_else(|| "upstream surface returned empty response".to_string())?;
    let status = parse_upstream_status(status_line)?;

    let mut content_type = String::new();
    let mut content_length: Option<usize> = None;
    let mut chunked = false;

    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        if name.eq_ignore_ascii_case("content-type") && content_type.is_empty() {
            if !value.contains(['\r', '\n']) {
                content_type = value.to_string();
            }
        } else if name.eq_ignore_ascii_case("content-length") {
            let parsed = value
                .parse::<usize>()
                .map_err(|_| "upstream surface returned invalid Content-Length".to_string())?;
            if let Some(prev) = content_length {
                if prev != parsed {
                    return Err(
                        "upstream surface returned conflicting Content-Length headers".to_string(),
                    );
                }
            }
            content_length = Some(parsed);
        } else if name.eq_ignore_ascii_case("transfer-encoding") {
            for token in value.split(',') {
                if token.trim().eq_ignore_ascii_case("chunked") {
                    chunked = true;
                }
            }
        }
    }

    Ok(UpstreamHead {
        status,
        content_type,
        content_length,
        chunked,
        body_prefix,
    })
}

fn parse_upstream_status(status_line: &str) -> Result<u16, String> {
    let rest = status_line
        .strip_prefix("HTTP/1.1 ")
        .or_else(|| status_line.strip_prefix("HTTP/1.0 "))
        .ok_or_else(|| format!("upstream surface returned invalid status line: {status_line}"))?;
    let code_str = rest.split_whitespace().next().unwrap_or("");
    if code_str.len() != 3 || !code_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!(
            "upstream surface returned invalid status code: {status_line}"
        ));
    }
    let code = code_str
        .parse::<u16>()
        .map_err(|_| format!("upstream surface returned invalid status code: {status_line}"))?;
    if !(100..=599).contains(&code) {
        return Err(format!(
            "upstream surface returned out-of-range status code: {code}"
        ));
    }
    Ok(code)
}

fn read_upstream_body(
    stream: &mut TcpStream,
    head: &UpstreamHead,
    deadline: Instant,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    if head.status == 204 || head.status == 304 {
        return Ok(Vec::new());
    }
    if head.chunked {
        return read_chunked_body(stream, &head.body_prefix, deadline, max_bytes);
    }
    if let Some(expected_len) = head.content_length {
        if expected_len > max_bytes {
            return Err("upstream surface response body exceeds size limit".to_string());
        }
        let mut body = Vec::with_capacity(expected_len);
        let initial = head.body_prefix.len().min(expected_len);
        body.extend_from_slice(&head.body_prefix[..initial]);
        let mut tmp = [0u8; 8192];
        while body.len() < expected_len {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err("timed out reading upstream surface response body".to_string());
            }
            let _ = stream.set_read_timeout(Some(remaining));
            let want = (expected_len - body.len()).min(tmp.len());
            match stream.read(&mut tmp[..want]) {
                Ok(0) => {
                    return Err(
                        "upstream surface closed connection before sending full response body"
                            .to_string(),
                    );
                }
                Ok(n) => body.extend_from_slice(&tmp[..n]),
                Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                Err(err)
                    if err.kind() == ErrorKind::TimedOut || err.kind() == ErrorKind::WouldBlock =>
                {
                    return Err("timed out reading upstream surface response body".to_string());
                }
                Err(err) => {
                    return Err(format!(
                        "failed reading upstream surface response body: {err}"
                    ));
                }
            }
        }
        return Ok(body);
    }

    if head.body_prefix.len() > max_bytes {
        return Err("upstream surface response body exceeds size limit".to_string());
    }
    let mut body = head.body_prefix.clone();
    let mut tmp = [0u8; 8192];
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("timed out reading upstream surface response body".to_string());
        }
        let _ = stream.set_read_timeout(Some(remaining));
        match stream.read(&mut tmp) {
            Ok(0) => return Ok(body),
            Ok(n) => {
                if body.len().saturating_add(n) > max_bytes {
                    return Err("upstream surface response body exceeds size limit".to_string());
                }
                body.extend_from_slice(&tmp[..n]);
            }
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err)
                if err.kind() == ErrorKind::TimedOut || err.kind() == ErrorKind::WouldBlock =>
            {
                return Err("timed out reading upstream surface response body".to_string());
            }
            Err(err) => {
                return Err(format!(
                    "failed reading upstream surface response body: {err}"
                ));
            }
        }
    }
}

fn find_crlf(buf: &[u8]) -> Option<usize> {
    buf.windows(2).position(|window| window == b"\r\n")
}

fn parse_chunk_size(line: &[u8]) -> Result<usize, String> {
    let text = std::str::from_utf8(line)
        .map_err(|_| "upstream surface returned non-UTF-8 chunk size".to_string())?;
    let hex = text.split(';').next().unwrap_or("").trim();
    if hex.is_empty() {
        return Err("upstream surface returned empty chunk size".to_string());
    }
    usize::from_str_radix(hex, 16)
        .map_err(|_| format!("upstream surface returned invalid chunk size: {hex}"))
}

fn read_chunked_body(
    stream: &mut TcpStream,
    prefix: &[u8],
    deadline: Instant,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    let mut pending = prefix.to_vec();
    let mut out = Vec::new();
    let mut tmp = [0u8; 8192];

    let mut fill = |pending: &mut Vec<u8>| -> Result<(), String> {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("timed out reading chunked upstream surface response".to_string());
        }
        let _ = stream.set_read_timeout(Some(remaining));
        loop {
            match stream.read(&mut tmp) {
                Ok(0) => {
                    return Err(
                        "upstream surface closed connection mid-chunked response".to_string()
                    );
                }
                Ok(n) => {
                    pending.extend_from_slice(&tmp[..n]);
                    return Ok(());
                }
                Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                Err(err)
                    if err.kind() == ErrorKind::TimedOut || err.kind() == ErrorKind::WouldBlock =>
                {
                    return Err("timed out reading chunked upstream surface response".to_string());
                }
                Err(err) => {
                    return Err(format!(
                        "failed reading chunked upstream surface response: {err}"
                    ));
                }
            }
        }
    };

    loop {
        let line_end = loop {
            if let Some(pos) = find_crlf(&pending) {
                break pos;
            }
            if pending.len() > 4096 {
                return Err("upstream surface chunk header line too long".to_string());
            }
            fill(&mut pending)?;
        };
        let chunk_len = parse_chunk_size(&pending[..line_end])?;
        pending.drain(..line_end + 2);
        if chunk_len == 0 {
            return Ok(out);
        }
        if out.len().saturating_add(chunk_len) > max_bytes {
            return Err("upstream surface response body exceeds size limit".to_string());
        }
        let needed = chunk_len + 2;
        while pending.len() < needed {
            fill(&mut pending)?;
        }
        if &pending[chunk_len..chunk_len + 2] != b"\r\n" {
            return Err("upstream surface chunk missing trailing CRLF".to_string());
        }
        out.extend_from_slice(&pending[..chunk_len]);
        pending.drain(..needed);
    }
}

fn stream_upstream_sse(
    mut upstream: TcpStream,
    initial_bytes: Vec<u8>,
    chunked: bool,
    client_stream: &mut TcpStream,
    stopping: &AtomicBool,
) {
    let _ = upstream.set_read_timeout(Some(PROXY_SSE_POLL_SLICE));
    let _ = client_stream.set_write_timeout(Some(Duration::from_secs(5)));
    if !chunked {
        if !initial_bytes.is_empty()
            && (client_stream.write_all(&initial_bytes).is_err() || client_stream.flush().is_err())
        {
            let _ = upstream.shutdown(Shutdown::Both);
            return;
        }
        let mut buf = [0u8; 4096];
        loop {
            if stopping.load(Ordering::Acquire) || is_peer_closed(client_stream) {
                break;
            }
            match upstream.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if client_stream.write_all(&buf[..n]).is_err() || client_stream.flush().is_err()
                    {
                        break;
                    }
                }
                Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                Err(err)
                    if err.kind() == ErrorKind::WouldBlock || err.kind() == ErrorKind::TimedOut =>
                {
                    continue;
                }
                Err(_) => break,
            }
        }
    } else {
        stream_chunked_upstream(&mut upstream, initial_bytes, client_stream, stopping);
    }
    let _ = upstream.shutdown(Shutdown::Both);
}

fn read_more_upstream_sse(
    upstream: &mut TcpStream,
    pending: &mut Vec<u8>,
    client_stream: &TcpStream,
    stopping: &AtomicBool,
) -> bool {
    let mut tmp = [0u8; 4096];
    loop {
        if stopping.load(Ordering::Acquire) || is_peer_closed(client_stream) {
            return false;
        }
        match upstream.read(&mut tmp) {
            Ok(0) => return false,
            Ok(n) => {
                pending.extend_from_slice(&tmp[..n]);
                return true;
            }
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err)
                if err.kind() == ErrorKind::WouldBlock || err.kind() == ErrorKind::TimedOut =>
            {
                continue;
            }
            Err(_) => return false,
        }
    }
}

fn stream_chunked_upstream(
    upstream: &mut TcpStream,
    mut pending: Vec<u8>,
    client_stream: &mut TcpStream,
    stopping: &AtomicBool,
) {
    loop {
        let line_end = loop {
            if let Some(pos) = find_crlf(&pending) {
                break pos;
            }
            if pending.len() > 4096
                || !read_more_upstream_sse(upstream, &mut pending, client_stream, stopping)
            {
                return;
            }
        };
        let Ok(chunk_len) = parse_chunk_size(&pending[..line_end]) else {
            return;
        };
        pending.drain(..line_end + 2);
        if chunk_len == 0 {
            return;
        }
        let mut remaining = chunk_len;
        while remaining > 0 {
            if pending.is_empty()
                && !read_more_upstream_sse(upstream, &mut pending, client_stream, stopping)
            {
                return;
            }
            let take = remaining.min(pending.len());
            if client_stream.write_all(&pending[..take]).is_err() || client_stream.flush().is_err()
            {
                return;
            }
            pending.drain(..take);
            remaining -= take;
        }
        while pending.len() < 2 {
            if !read_more_upstream_sse(upstream, &mut pending, client_stream, stopping) {
                return;
            }
        }
        if &pending[..2] != b"\r\n" {
            return;
        }
        pending.drain(..2);
    }
}

fn upstream_to_response(status: u16, content_type: &str, body: Vec<u8>) -> Response {
    let trimmed = content_type.trim();
    match trimmed {
        "application/json" => Response::bytes(status, "application/json", body),
        "text/plain; charset=utf-8" => Response::bytes(status, "text/plain; charset=utf-8", body),
        "text/plain" => Response::bytes(status, "text/plain", body),
        "text/html; charset=utf-8" => Response::bytes(status, "text/html; charset=utf-8", body),
        "text/css; charset=utf-8" => Response::bytes(status, "text/css; charset=utf-8", body),
        "application/javascript; charset=utf-8" => {
            Response::bytes(status, "application/javascript; charset=utf-8", body)
        }
        "text/event-stream" => Response::bytes(status, "text/event-stream", body),
        "image/png" => Response::bytes(status, "image/png", body),
        "image/jpeg" => Response::bytes(status, "image/jpeg", body),
        "image/gif" => Response::bytes(status, "image/gif", body),
        "image/webp" => Response::bytes(status, "image/webp", body),
        "image/svg+xml" => Response::bytes(status, "image/svg+xml", body),
        "application/pdf" => Response::bytes(status, "application/pdf", body),
        "application/octet-stream" | "" => {
            Response::bytes(status, "application/octet-stream", body)
        }
        other => {
            let static_ct = if other.to_ascii_lowercase().starts_with("application/json") {
                "application/json"
            } else if other.to_ascii_lowercase().starts_with("text/plain") {
                "text/plain; charset=utf-8"
            } else if other.to_ascii_lowercase().starts_with("text/html") {
                "text/html; charset=utf-8"
            } else if other.to_ascii_lowercase().starts_with("text/event-stream") {
                "text/event-stream"
            } else {
                "application/octet-stream"
            };
            let mut resp = Response::bytes(status, static_ct, body);
            if !other.contains(['\r', '\n']) {
                resp = resp.with_header("Content-Type", other.to_string());
            }
            resp
        }
    }
}
