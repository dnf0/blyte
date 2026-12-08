//! Minimal pure-Rust RFC 6455 WebSocket client restricted to loopback addresses.

use std::io::{ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::attachments::base64_encode;

/// Default maximum WebSocket message size (16 MiB, sized for full-page PNG screenshots).
pub const DEFAULT_MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;
/// Default socket connect, read, and write timeout.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const MAX_HANDSHAKE_HEADER_BYTES: usize = 16 * 1024;
const MAX_CONTROL_PAYLOAD_BYTES: usize = 125;

const OPCODE_CONTINUATION: u8 = 0x0;
const OPCODE_TEXT: u8 = 0x1;
const OPCODE_BINARY: u8 = 0x2;
const OPCODE_CLOSE: u8 = 0x8;
const OPCODE_PING: u8 = 0x9;
const OPCODE_PONG: u8 = 0xA;

static ENTROPY_COUNTER: AtomicU64 = AtomicU64::new(1);

/// A decoded WebSocket message received from the remote endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WsMessage {
    Text(String),
    Binary(Vec<u8>),
    Close(Option<u16>, String),
}

/// Parsed loopback WebSocket endpoint details.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoopbackWsUrl {
    pub addr: SocketAddr,
    pub host_header: String,
    pub path: String,
}

/// Computes the 20-byte FIPS 180-4 SHA-1 digest of `data`.
pub fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h0: u32 = 0x6745_2301;
    let mut h1: u32 = 0xEFCD_AB89;
    let mut h2: u32 = 0x98BA_DCFE;
    let mut h3: u32 = 0x1032_5476;
    let mut h4: u32 = 0xC3D2_E1F0;

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0u32; 80];
    for chunk in padded.as_chunks::<64>().0 {
        for (i, word) in w.iter_mut().take(16).enumerate() {
            let offset = i * 4;
            *word = u32::from_be_bytes([
                chunk[offset],
                chunk[offset + 1],
                chunk[offset + 2],
                chunk[offset + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }

        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (i, &word) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }

        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }

    let mut out = [0u8; 20];
    out[0..4].copy_from_slice(&h0.to_be_bytes());
    out[4..8].copy_from_slice(&h1.to_be_bytes());
    out[8..12].copy_from_slice(&h2.to_be_bytes());
    out[12..16].copy_from_slice(&h3.to_be_bytes());
    out[16..20].copy_from_slice(&h4.to_be_bytes());
    out
}

/// Computes the RFC 6455 `Sec-WebSocket-Accept` header value for `client_key`.
pub fn compute_accept_key(client_key: &str) -> String {
    let mut combined = String::with_capacity(client_key.len() + WS_GUID.len());
    combined.push_str(client_key.trim());
    combined.push_str(WS_GUID);
    let digest = sha1(combined.as_bytes());
    base64_encode(&digest)
}

/// Parses a `ws://` URL and verifies that its target host is strictly loopback.
pub fn parse_loopback_ws_url(raw: &str) -> Result<LoopbackWsUrl, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("WebSocket URL must not be empty".to_string());
    }
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("WebSocket URL contains whitespace or control characters".to_string());
    }
    let Some((scheme_raw, rest)) = trimmed.split_once("://") else {
        return Err(format!("invalid WebSocket URL (missing scheme): {trimmed}"));
    };
    if !scheme_raw.eq_ignore_ascii_case("ws") {
        return Err(format!(
            "only ws:// loopback URLs are supported (rejected scheme: {scheme_raw}://)"
        ));
    }

    let (authority, path) = match rest.find(['/', '?']) {
        Some(idx) => {
            let (auth, tail) = rest.split_at(idx);
            let normalized = if tail.starts_with('?') {
                format!("/{tail}")
            } else {
                tail.to_string()
            };
            (auth, normalized)
        }
        None => (rest, "/".to_string()),
    };

    if authority.is_empty() {
        return Err("WebSocket URL is missing host and port".to_string());
    }
    if authority.contains('@') {
        return Err("WebSocket URL must not contain credentials".to_string());
    }

    let (host, port) = if let Some(after_bracket) = authority.strip_prefix('[') {
        let Some((v6_host, tail)) = after_bracket.split_once(']') else {
            return Err("WebSocket URL contains an unclosed IPv6 bracket".to_string());
        };
        let Some(port_str) = tail.strip_prefix(':') else {
            return Err("WebSocket URL must include an explicit port".to_string());
        };
        let port = port_str
            .parse::<u16>()
            .map_err(|_| format!("invalid WebSocket port: {port_str}"))?;
        (v6_host, port)
    } else {
        let Some((h, port_str)) = authority.rsplit_once(':') else {
            return Err("WebSocket URL must include an explicit port".to_string());
        };
        if h.contains(':') {
            return Err("IPv6 WebSocket host must be enclosed in brackets".to_string());
        }
        let port = port_str
            .parse::<u16>()
            .map_err(|_| format!("invalid WebSocket port: {port_str}"))?;
        (h, port)
    };

    if port == 0 {
        return Err("WebSocket URL port must be non-zero".to_string());
    }

    let ip: IpAddr = if host.eq_ignore_ascii_case("localhost") {
        IpAddr::V4(Ipv4Addr::LOCALHOST)
    } else if let Ok(parsed_ip) = host.parse::<IpAddr>() {
        if !parsed_ip.is_loopback() {
            return Err(format!(
                "refusing non-loopback WebSocket host: {host} (only 127.0.0.1, ::1, or localhost allowed)"
            ));
        }
        parsed_ip
    } else {
        return Err(format!(
            "refusing non-loopback WebSocket host: {host} (only 127.0.0.1, ::1, or localhost allowed)"
        ));
    };

    let host_header = match ip {
        IpAddr::V6(v6) if v6 == Ipv6Addr::LOCALHOST => format!("[::1]:{port}"),
        _ => format!("{host}:{port}"),
    };

    Ok(LoopbackWsUrl {
        addr: SocketAddr::new(ip, port),
        host_header,
        path,
    })
}

fn next_pseudo_random_bytes<const N: usize>() -> Result<[u8; N], String> {
    next_pseudo_random_bytes_at(SystemTime::now())
}

fn next_pseudo_random_bytes_at<const N: usize>(now: SystemTime) -> Result<[u8; N], String> {
    let mut seed = Vec::with_capacity(40);
    let nanos = now
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .map_err(|e| format!("system clock is before UNIX_EPOCH: {e}"))?;
    let counter = ENTROPY_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let stack_addr = (&counter as *const u64) as usize;
    seed.extend_from_slice(&nanos.to_le_bytes());
    seed.extend_from_slice(&counter.to_le_bytes());
    seed.extend_from_slice(&pid.to_le_bytes());
    seed.extend_from_slice(&stack_addr.to_le_bytes());

    let digest = sha1(&seed);
    let mut out = [0u8; N];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = digest[i % digest.len()];
    }
    Ok(out)
}

/// Minimal synchronous RFC 6455 WebSocket client over loopback TCP.
pub struct WsClient {
    stream: TcpStream,
    max_frame_bytes: usize,
    close_sent: bool,
}

impl WsClient {
    /// Connects to a loopback `ws://` URL using [`DEFAULT_TIMEOUT`].
    pub fn connect(url: &str) -> Result<Self, String> {
        Self::connect_with_timeout(url, DEFAULT_TIMEOUT)
    }

    /// Connects to a loopback `ws://` URL with an explicit timeout for connect, read, and write.
    pub fn connect_with_timeout(url: &str, timeout: Duration) -> Result<Self, String> {
        let parsed = parse_loopback_ws_url(url)?;
        let mut stream = TcpStream::connect_timeout(&parsed.addr, timeout)
            .map_err(|e| format!("failed to connect WebSocket to {}: {e}", parsed.addr))?;
        stream
            .set_read_timeout(Some(timeout))
            .map_err(|e| format!("failed to set WebSocket read timeout: {e}"))?;
        stream
            .set_write_timeout(Some(timeout))
            .map_err(|e| format!("failed to set WebSocket write timeout: {e}"))?;
        let _ = stream.set_nodelay(true);

        let key_bytes: [u8; 16] = next_pseudo_random_bytes()?;
        let client_key = base64_encode(&key_bytes);
        let expected_accept = compute_accept_key(&client_key);

        let request = format!(
            "GET {} HTTP/1.1\r\n\
             Host: {}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: {}\r\n\
             Sec-WebSocket-Version: 13\r\n\
             \r\n",
            parsed.path, parsed.host_header, client_key
        );
        stream
            .write_all(request.as_bytes())
            .map_err(|e| format!("failed to write WebSocket upgrade request: {e}"))?;
        stream
            .flush()
            .map_err(|e| format!("failed to flush WebSocket upgrade request: {e}"))?;

        let response_head = read_http_response_head(&mut stream)?;
        verify_handshake_response(&response_head, &expected_accept)?;

        Ok(Self {
            stream,
            max_frame_bytes: DEFAULT_MAX_FRAME_BYTES,
            close_sent: false,
        })
    }

    /// Sets the maximum accepted payload size for a single or reassembled WebSocket message.
    pub fn set_max_frame_bytes(&mut self, max_bytes: usize) {
        self.max_frame_bytes = max_bytes;
    }

    /// Updates the underlying socket read timeout.
    pub fn set_read_timeout(&mut self, timeout: Option<Duration>) -> Result<(), String> {
        self.stream
            .set_read_timeout(timeout)
            .map_err(|e| format!("failed to update WebSocket read timeout: {e}"))
    }

    /// Sends a masked UTF-8 text frame.
    pub fn send_text(&mut self, text: &str) -> Result<(), String> {
        self.send_frame(OPCODE_TEXT, text.as_bytes())
    }

    /// Sends a masked ping control frame.
    pub fn send_ping(&mut self, payload: &[u8]) -> Result<(), String> {
        if payload.len() > MAX_CONTROL_PAYLOAD_BYTES {
            return Err("WebSocket ping payload exceeds 125 bytes".to_string());
        }
        self.send_frame(OPCODE_PING, payload)
    }

    /// Sends a masked pong control frame.
    pub fn send_pong(&mut self, payload: &[u8]) -> Result<(), String> {
        if payload.len() > MAX_CONTROL_PAYLOAD_BYTES {
            return Err("WebSocket pong payload exceeds 125 bytes".to_string());
        }
        self.send_frame(OPCODE_PONG, payload)
    }

    /// Sends a masked close frame with status `code` and optional UTF-8 `reason`.
    pub fn send_close(&mut self, code: u16, reason: &str) -> Result<(), String> {
        if self.close_sent {
            return Ok(());
        }
        let reason_bytes = reason.as_bytes();
        let max_reason = MAX_CONTROL_PAYLOAD_BYTES - 2;
        let truncated_len = if reason_bytes.len() <= max_reason {
            reason_bytes.len()
        } else {
            let mut end = max_reason;
            while end > 0 && !reason.is_char_boundary(end) {
                end -= 1;
            }
            end
        };
        let mut payload = Vec::with_capacity(2 + truncated_len);
        payload.extend_from_slice(&code.to_be_bytes());
        payload.extend_from_slice(&reason_bytes[..truncated_len]);
        self.close_sent = true;
        self.send_frame(OPCODE_CLOSE, &payload)
    }

    /// Receives the next complete message, transparently answering pings and reassembling fragments.
    pub fn recv(&mut self) -> Result<WsMessage, String> {
        match self.recv_inner(false)? {
            Some(msg) => Ok(msg),
            None => Err("WebSocket read timed out".to_string()),
        }
    }

    /// Receives the next complete message using `timeout`, returning `Ok(None)` on read timeout.
    pub fn recv_with_timeout(&mut self, timeout: Duration) -> Result<Option<WsMessage>, String> {
        let prev = self
            .stream
            .read_timeout()
            .map_err(|e| format!("failed to inspect WebSocket read timeout: {e}"))?;
        let effective = if timeout.is_zero() {
            Duration::from_millis(1)
        } else {
            timeout
        };
        self.set_read_timeout(Some(effective))?;
        let result = self.recv_inner(true);
        let _ = self.set_read_timeout(prev);
        result
    }

    fn send_frame(&mut self, opcode: u8, payload: &[u8]) -> Result<(), String> {
        let mut header = Vec::with_capacity(14);
        header.push(0x80 | (opcode & 0x0F));

        let len = payload.len();
        if len < 126 {
            header.push(0x80 | (len as u8));
        } else if len <= u16::MAX as usize {
            header.push(0x80 | 126);
            header.extend_from_slice(&(len as u16).to_be_bytes());
        } else {
            header.push(0x80 | 127);
            header.extend_from_slice(&(len as u64).to_be_bytes());
        }

        let mask: [u8; 4] = next_pseudo_random_bytes()?;
        header.extend_from_slice(&mask);

        let mut masked = Vec::with_capacity(len);
        for (i, &b) in payload.iter().enumerate() {
            masked.push(b ^ mask[i & 3]);
        }

        self.stream
            .write_all(&header)
            .map_err(|e| format!("failed to write WebSocket frame header: {e}"))?;
        if !masked.is_empty() {
            self.stream
                .write_all(&masked)
                .map_err(|e| format!("failed to write WebSocket frame payload: {e}"))?;
        }
        self.stream
            .flush()
            .map_err(|e| format!("failed to flush WebSocket frame: {e}"))?;
        Ok(())
    }

    fn recv_inner(&mut self, allow_timeout: bool) -> Result<Option<WsMessage>, String> {
        let mut frag_opcode: Option<u8> = None;
        let mut frag_buf: Vec<u8> = Vec::new();

        loop {
            let Some(frame) = self.read_single_frame(allow_timeout && frag_opcode.is_none())?
            else {
                return Ok(None);
            };

            match frame.opcode {
                OPCODE_PING => {
                    if !frame.fin || frame.payload.len() > MAX_CONTROL_PAYLOAD_BYTES {
                        return Err("invalid WebSocket ping control frame".to_string());
                    }
                    self.send_pong(&frame.payload)?;
                }
                OPCODE_PONG => {
                    if !frame.fin || frame.payload.len() > MAX_CONTROL_PAYLOAD_BYTES {
                        return Err("invalid WebSocket pong control frame".to_string());
                    }
                }
                OPCODE_CLOSE => {
                    if !frame.fin || frame.payload.len() > MAX_CONTROL_PAYLOAD_BYTES {
                        return Err("invalid WebSocket close control frame".to_string());
                    }
                    let (code, reason) = parse_close_payload(&frame.payload);
                    if !self.close_sent {
                        let _ = self.send_close(code.unwrap_or(1000), "");
                    }
                    return Ok(Some(WsMessage::Close(code, reason)));
                }
                OPCODE_TEXT | OPCODE_BINARY => {
                    if frag_opcode.is_some() {
                        return Err(
                            "unexpected new data frame while reassembling fragmented message"
                                .to_string(),
                        );
                    }
                    if frame.fin {
                        return Ok(Some(decode_data_message(frame.opcode, frame.payload)?));
                    }
                    frag_opcode = Some(frame.opcode);
                    frag_buf = frame.payload;
                }
                OPCODE_CONTINUATION => {
                    let Some(initial_op) = frag_opcode else {
                        return Err("unexpected WebSocket continuation frame".to_string());
                    };
                    if frag_buf.len().saturating_add(frame.payload.len()) > self.max_frame_bytes {
                        return Err(format!(
                            "fragmented WebSocket message exceeds limit of {} bytes",
                            self.max_frame_bytes
                        ));
                    }
                    frag_buf.extend_from_slice(&frame.payload);
                    if frame.fin {
                        let payload = std::mem::take(&mut frag_buf);
                        return Ok(Some(decode_data_message(initial_op, payload)?));
                    }
                }
                other => {
                    return Err(format!("unsupported WebSocket opcode: 0x{other:x}"));
                }
            }
        }
    }

    fn read_single_frame(
        &mut self,
        allow_initial_timeout: bool,
    ) -> Result<Option<RawFrame>, String> {
        let mut head = [0u8; 2];
        if !read_exact_or_timeout(&mut self.stream, &mut head, allow_initial_timeout)? {
            return Ok(None);
        }

        let fin = (head[0] & 0x80) != 0;
        let rsv = head[0] & 0x70;
        if rsv != 0 {
            return Err(format!(
                "WebSocket frame has non-zero reserved bits: 0x{rsv:02x}"
            ));
        }
        let opcode = head[0] & 0x0F;
        let masked = (head[1] & 0x80) != 0;
        let len_code = head[1] & 0x7F;

        let payload_len: usize = match len_code {
            0..=125 => len_code as usize,
            126 => {
                let mut ext = [0u8; 2];
                self.stream
                    .read_exact(&mut ext)
                    .map_err(|e| format!("failed to read WebSocket 16-bit length: {e}"))?;
                u16::from_be_bytes(ext) as usize
            }
            127 => {
                let mut ext = [0u8; 8];
                self.stream
                    .read_exact(&mut ext)
                    .map_err(|e| format!("failed to read WebSocket 64-bit length: {e}"))?;
                let raw_len = u64::from_be_bytes(ext);
                if raw_len > self.max_frame_bytes as u64 {
                    return Err(format!(
                        "WebSocket frame length {raw_len} exceeds limit of {} bytes",
                        self.max_frame_bytes
                    ));
                }
                raw_len as usize
            }
            _ => unreachable!(),
        };

        if payload_len > self.max_frame_bytes {
            return Err(format!(
                "WebSocket frame length {payload_len} exceeds limit of {} bytes",
                self.max_frame_bytes
            ));
        }

        let mask_key = if masked {
            let mut key = [0u8; 4];
            self.stream
                .read_exact(&mut key)
                .map_err(|e| format!("failed to read WebSocket mask key: {e}"))?;
            Some(key)
        } else {
            None
        };

        let mut payload = vec![0u8; payload_len];
        if payload_len > 0 {
            self.stream
                .read_exact(&mut payload)
                .map_err(|e| format!("failed to read WebSocket frame payload: {e}"))?;
        }
        if let Some(key) = mask_key {
            for (i, byte) in payload.iter_mut().enumerate() {
                *byte ^= key[i & 3];
            }
        }

        Ok(Some(RawFrame {
            fin,
            opcode,
            payload,
        }))
    }
}

struct RawFrame {
    fin: bool,
    opcode: u8,
    payload: Vec<u8>,
}

fn read_exact_or_timeout(
    stream: &mut TcpStream,
    buf: &mut [u8],
    allow_initial_timeout: bool,
) -> Result<bool, String> {
    let mut filled = 0usize;
    while filled < buf.len() {
        match stream.read(&mut buf[filled..]) {
            Ok(0) => {
                return Err("WebSocket connection closed unexpectedly".to_string());
            }
            Ok(n) => {
                filled += n;
            }
            Err(e)
                if allow_initial_timeout
                    && filled == 0
                    && matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
            {
                return Ok(false);
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => {
                return Err(format!("WebSocket read error: {e}"));
            }
        }
    }
    Ok(true)
}

fn decode_data_message(opcode: u8, payload: Vec<u8>) -> Result<WsMessage, String> {
    match opcode {
        OPCODE_TEXT => {
            let text = String::from_utf8(payload)
                .map_err(|e| format!("WebSocket text frame is not valid UTF-8: {e}"))?;
            Ok(WsMessage::Text(text))
        }
        OPCODE_BINARY => Ok(WsMessage::Binary(payload)),
        other => Err(format!("unexpected data opcode: 0x{other:x}")),
    }
}

fn parse_close_payload(payload: &[u8]) -> (Option<u16>, String) {
    if payload.len() >= 2 {
        let code = u16::from_be_bytes([payload[0], payload[1]]);
        let reason = String::from_utf8_lossy(&payload[2..]).into_owned();
        (Some(code), reason)
    } else {
        (None, String::new())
    }
}

fn read_http_response_head(stream: &mut TcpStream) -> Result<String, String> {
    let mut raw = Vec::with_capacity(512);
    let mut byte = [0u8; 1];
    while raw.len() < MAX_HANDSHAKE_HEADER_BYTES {
        match stream.read(&mut byte) {
            Ok(0) => {
                return Err("EOF while reading WebSocket handshake response".to_string());
            }
            Ok(_) => {
                raw.push(byte[0]);
                if raw.len() >= 4 && &raw[raw.len() - 4..] == b"\r\n\r\n" {
                    return String::from_utf8(raw).map_err(|e| {
                        format!("WebSocket handshake headers are not valid UTF-8: {e}")
                    });
                }
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => {
                return Err(format!("failed to read WebSocket handshake response: {e}"));
            }
        }
    }
    Err("WebSocket handshake response headers exceeded maximum size".to_string())
}

fn verify_handshake_response(raw_headers: &str, expected_accept: &str) -> Result<(), String> {
    let mut lines = raw_headers.split("\r\n");
    let Some(status_line) = lines.next() else {
        return Err("empty WebSocket handshake response".to_string());
    };
    let mut status_parts = status_line.split_whitespace();
    let http_ver = status_parts.next().ok_or_else(|| {
        format!("WebSocket handshake status line is missing HTTP version: `{status_line}`")
    })?;
    let status_code = status_parts.next().ok_or_else(|| {
        format!("WebSocket handshake status line is missing status code: `{status_line}`")
    })?;
    if !http_ver.starts_with("HTTP/1.") || status_code != "101" {
        return Err(format!("WebSocket upgrade rejected: {status_line}"));
    }

    let mut upgrade_ok = false;
    let mut connection_ok = false;
    let mut accept_value: Option<&str> = None;

    for line in lines {
        if line.is_empty() {
            break;
        }
        let Some((name, val)) = line.split_once(':') else {
            continue;
        };
        let name_trimmed = name.trim();
        let val_trimmed = val.trim();
        if name_trimmed.eq_ignore_ascii_case("upgrade")
            && val_trimmed.eq_ignore_ascii_case("websocket")
        {
            upgrade_ok = true;
        } else if name_trimmed.eq_ignore_ascii_case("connection")
            && val_trimmed
                .split(',')
                .any(|tok| tok.trim().eq_ignore_ascii_case("upgrade"))
        {
            connection_ok = true;
        } else if name_trimmed.eq_ignore_ascii_case("sec-websocket-accept") {
            accept_value = Some(val_trimmed);
        }
    }

    if !upgrade_ok {
        return Err("WebSocket handshake missing `Upgrade: websocket` header".to_string());
    }
    if !connection_ok {
        return Err("WebSocket handshake missing `Connection: Upgrade` header".to_string());
    }
    match accept_value {
        Some(actual) if actual == expected_accept => Ok(()),
        Some(actual) => Err(format!(
            "WebSocket Sec-WebSocket-Accept mismatch: expected {expected_accept}, got {actual}"
        )),
        None => Err("WebSocket handshake missing `Sec-WebSocket-Accept` header".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha1_matches_standard_rfc_vectors() {
        let hex = |bytes: [u8; 20]| -> String {
            let mut s = String::with_capacity(40);
            for b in bytes {
                s.push_str(&format!("{b:02x}"));
            }
            s
        };
        assert_eq!(hex(sha1(b"")), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(
            hex(sha1(b"abc")),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        assert_eq!(
            hex(sha1(
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
            )),
            "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
        );
    }

    #[test]
    fn accept_key_matches_rfc_6455_example() {
        assert_eq!(
            compute_accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[test]
    fn parse_loopback_ws_url_accepts_loopback_and_rejects_remote() {
        let ok = parse_loopback_ws_url("ws://127.0.0.1:9222/devtools/page/1").unwrap();
        assert_eq!(ok.addr, "127.0.0.1:9222".parse().unwrap());
        assert_eq!(ok.path, "/devtools/page/1");

        let ok_local = parse_loopback_ws_url("ws://localhost:9333/ws").unwrap();
        assert_eq!(ok_local.addr, "127.0.0.1:9333".parse().unwrap());

        let ok_v6 = parse_loopback_ws_url("ws://[::1]:9444/devtools/page/2").unwrap();
        assert_eq!(ok_v6.addr, "[::1]:9444".parse().unwrap());

        for bad in [
            "wss://127.0.0.1:9222/ws",
            "ws://example.com:9222/ws",
            "ws://192.168.1.10:9222/ws",
            "ws://127.0.0.1/ws",
            "ws://127.0.0.1:0/ws",
            "http://127.0.0.1:9222/ws",
        ] {
            assert!(
                parse_loopback_ws_url(bad).is_err(),
                "expected rejection for {bad}"
            );
        }
    }

    #[test]
    fn next_pseudo_random_bytes_errors_before_unix_epoch() {
        let before_epoch = UNIX_EPOCH - Duration::from_secs(1);
        let err = next_pseudo_random_bytes_at::<16>(before_epoch)
            .expect_err("clock before UNIX_EPOCH must fail");
        assert!(err.contains("UNIX_EPOCH"), "err={err}");
    }

    #[test]
    fn verify_handshake_response_errors_when_http_version_or_status_code_missing() {
        let err_ver = verify_handshake_response("\r\n\r\n", "accept")
            .expect_err("missing HTTP version must fail");
        assert!(err_ver.contains("HTTP version"), "err={err_ver}");

        let err_code = verify_handshake_response("HTTP/1.1\r\n\r\n", "accept")
            .expect_err("missing status code must fail");
        assert!(err_code.contains("status code"), "err={err_code}");
    }
}
