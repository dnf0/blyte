//! Built-in `web_fetch` and `web_search` tools for the surface conversation model.
//!
//! All outbound requests enforce HTTPS and SSRF IP validation on every DNS resolution
//! and redirect hop. Outputs are size-bounded and passed through [`Redactor`].

use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use blyte_agent::redact::Redactor;
use blyte_agent::tools::{ToolOutcome, WebToolAccess};
use blyte_provider::ToolSpec;
use serde_json::{json, Value};

pub const DEFAULT_TIMEOUT_SECS: u64 = 30;
pub const DEFAULT_MAX_REDIRECTS: usize = 5;
pub const DEFAULT_MAX_RAW_BYTES: usize = 4 * 1024 * 1024;
pub const DEFAULT_MAX_OUTPUT_BYTES: usize = 48 * 1024;
pub const DEFAULT_SEARCH_MAX_RESULTS: usize = 5;
pub const MIN_SEARCH_MAX_RESULTS: usize = 1;
pub const MAX_SEARCH_MAX_RESULTS: usize = 20;

const BRAVE_SEARCH_ENDPOINT: &str = "https://api.search.brave.com/res/v1/web/search";
const TAVILY_SEARCH_ENDPOINT: &str = "https://api.tavily.com/search";
const DUCKDUCKGO_HTML_ENDPOINT: &str = "https://html.duckduckgo.com/html/";
const USER_AGENT: &str = "Mozilla/5.0 (compatible; blyte/1.0; +https://github.com/blyte)";

/// Configuration controlling `web_fetch` timeouts, size caps, and redirect limits.
#[derive(Debug, Clone)]
pub struct WebFetchConfig {
    pub timeout: Duration,
    pub max_redirects: usize,
    pub max_raw_bytes: usize,
    pub max_output_bytes: usize,
    /// Allows `http://` and loopback addresses solely for offline unit and integration tests.
    pub allow_insecure_loopback: bool,
}

impl Default for WebFetchConfig {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(DEFAULT_TIMEOUT_SECS),
            max_redirects: DEFAULT_MAX_REDIRECTS,
            max_raw_bytes: DEFAULT_MAX_RAW_BYTES,
            max_output_bytes: DEFAULT_MAX_OUTPUT_BYTES,
            allow_insecure_loopback: false,
        }
    }
}

/// A single normalized web search hit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchResult {
    pub title: String,
    pub url: String,
    pub snippet: String,
}

/// Live-toggleable [`WebToolAccess`] implementation wired into surface conversation turns.
pub struct SurfaceWebTools {
    enabled: Arc<AtomicBool>,
    config: WebFetchConfig,
}

impl SurfaceWebTools {
    pub fn new(enabled: Arc<AtomicBool>) -> Self {
        Self {
            enabled,
            config: WebFetchConfig::default(),
        }
    }

    pub fn with_config(enabled: Arc<AtomicBool>, config: WebFetchConfig) -> Self {
        Self { enabled, config }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }
}

impl WebToolAccess for SurfaceWebTools {
    fn tool_specs(&self) -> Vec<ToolSpec> {
        if !self.is_enabled() {
            return Vec::new();
        }
        vec![web_fetch_spec(), web_search_spec()]
    }

    fn execute(&self, name: &str, args: &Value, root: &Path) -> Option<ToolOutcome> {
        if !matches!(name, "web_fetch" | "web_search") {
            return None;
        }
        if !self.is_enabled() {
            return Some(ToolOutcome::err(
                "web tools are disabled for this surface; enable Web access in Integrations",
            ));
        }
        match name {
            "web_fetch" => {
                let Some(url) = args
                    .get("url")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return Some(ToolOutcome::err("web_fetch requires a non-empty url"));
                };
                match web_fetch_with_config(url, &self.config, root) {
                    Ok(text) => Some(ToolOutcome::ok(text)),
                    Err(err) => Some(ToolOutcome::err(err)),
                }
            }
            "web_search" => {
                let Some(query) = args
                    .get("query")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return Some(ToolOutcome::err("web_search requires a non-empty query"));
                };
                let max_results = args
                    .get("max_results")
                    .and_then(|v| v.as_u64())
                    .map(|n| n as usize);
                let allowed_domains = match args.get("allowed_domains") {
                    None | Some(Value::Null) => None,
                    Some(Value::Array(items)) => {
                        let mut domains = Vec::with_capacity(items.len());
                        for item in items {
                            match item.as_str() {
                                Some(s) => domains.push(s.to_string()),
                                None => {
                                    return Some(ToolOutcome::err(
                                        "allowed_domains must be an array of strings",
                                    ));
                                }
                            }
                        }
                        Some(domains)
                    }
                    Some(_) => {
                        return Some(ToolOutcome::err(
                            "allowed_domains must be an array of strings",
                        ));
                    }
                };
                match web_search_for_root(query, max_results, allowed_domains, root) {
                    Ok(text) => Some(ToolOutcome::ok(text)),
                    Err(err) => Some(ToolOutcome::err(err)),
                }
            }
            _ => None,
        }
    }

    fn is_parallel_safe(&self, name: &str) -> bool {
        self.is_enabled() && matches!(name, "web_fetch" | "web_search")
    }
}

pub fn web_fetch_spec() -> ToolSpec {
    ToolSpec {
        name: "web_fetch".into(),
        description: "Fetch an HTTPS web page and return clean readable text (up to 48 KiB). Only public HTTPS hosts are allowed; private and local network addresses are blocked.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "url": {
                    "type": "string",
                    "description": "The https:// URL to fetch"
                }
            },
            "required": ["url"]
        }),
    }
}

pub fn web_search_spec() -> ToolSpec {
    ToolSpec {
        name: "web_search".into(),
        description: "Search the public web and return titles, URLs, and snippets. Supports optional max_results (1-20, default 5) and allowed_domains filtering.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "Search query"
                },
                "max_results": {
                    "type": "integer",
                    "description": "Maximum number of results to return (1-20, default 5)"
                },
                "allowed_domains": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Optional list of domains to restrict results to (exact or subdomain match)"
                }
            },
            "required": ["query"]
        }),
    }
}

/// Returns `true` if `ip` belongs to a loopback, private, link-local, CGNAT,
/// unspecified, multicast, broadcast, or reserved range that SSRF protection blocks.
pub fn is_blocked_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_blocked_ipv4(v4),
        IpAddr::V6(v6) => is_blocked_ipv6(v6),
    }
}

fn is_blocked_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _d] = ip.octets();
    if a == 0 {
        return true;
    }
    if a == 10 {
        return true;
    }
    if a == 100 && (b & 0xc0) == 64 {
        return true;
    }
    if a == 127 {
        return true;
    }
    if a == 169 && b == 254 {
        return true;
    }
    if a == 172 && (16..=31).contains(&b) {
        return true;
    }
    if a == 192 && b == 0 && (c == 0 || c == 2) {
        return true;
    }
    if a == 192 && b == 168 {
        return true;
    }
    if a == 198 && (b == 18 || b == 19) {
        return true;
    }
    if a == 198 && b == 51 && c == 100 {
        return true;
    }
    if a == 203 && b == 0 && c == 113 {
        return true;
    }
    if a >= 224 {
        return true;
    }
    false
}

fn is_blocked_ipv6(ip: Ipv6Addr) -> bool {
    if ip.is_unspecified() || ip.is_loopback() || ip.is_multicast() {
        return true;
    }
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_blocked_ipv4(v4);
    }
    let seg = ip.segments();
    if (seg[0] & 0xfe00) == 0xfc00 {
        return true;
    }
    if (seg[0] & 0xffc0) == 0xfe80 || (seg[0] & 0xffc0) == 0xfec0 {
        return true;
    }
    if seg[0] == 0x2001 && seg[1] == 0x0db8 {
        return true;
    }
    if seg[0] == 0x2001 && seg[1] == 0x0000 {
        return true;
    }
    if seg[0..6] == [0, 0, 0, 0, 0, 0] {
        let v4 = Ipv4Addr::new(
            (seg[6] >> 8) as u8,
            (seg[6] & 0xff) as u8,
            (seg[7] >> 8) as u8,
            (seg[7] & 0xff) as u8,
        );
        return is_blocked_ipv4(v4);
    }
    if seg[0] == 0x0064 && seg[1] == 0xff9b && seg[2..6] == [0, 0, 0, 0] {
        let v4 = Ipv4Addr::new(
            (seg[6] >> 8) as u8,
            (seg[6] & 0xff) as u8,
            (seg[7] >> 8) as u8,
            (seg[7] & 0xff) as u8,
        );
        return is_blocked_ipv4(v4);
    }
    if seg[0] == 0x2002 {
        let v4 = Ipv4Addr::new(
            (seg[1] >> 8) as u8,
            (seg[1] & 0xff) as u8,
            (seg[2] >> 8) as u8,
            (seg[2] & 0xff) as u8,
        );
        return is_blocked_ipv4(v4);
    }
    false
}

/// Validates that `ip` is a public routable address permitted by SSRF protection.
pub fn validate_ip(ip: IpAddr) -> Result<(), String> {
    if is_blocked_ip(ip) {
        return Err(format!("blocked non-public IP address: {ip}"));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedUrl {
    scheme: String,
    host: String,
    port: u16,
    path_and_query: String,
    raw: String,
}

impl ParsedUrl {
    fn parse(raw: &str, allow_insecure_loopback: bool) -> Result<Self, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("URL must not be empty".to_string());
        }
        if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return Err("URL contains invalid whitespace or control characters".to_string());
        }
        let Some((scheme_raw, rest)) = trimmed.split_once("://") else {
            return Err(format!(
                "only https:// URLs are supported (rejected: {trimmed})"
            ));
        };
        let scheme = scheme_raw.to_ascii_lowercase();
        let is_https = scheme == "https";
        let is_http = scheme == "http";
        if !is_https && !(allow_insecure_loopback && is_http) {
            return Err(format!(
                "only https:// URLs are supported (rejected scheme: {scheme}://)"
            ));
        }

        let without_fragment = rest.split('#').next().unwrap_or(rest);
        let (authority, path_and_query) = match without_fragment.find(['/', '?']) {
            Some(idx) => {
                let (auth, tail) = without_fragment.split_at(idx);
                let normalized_tail = if tail.starts_with('?') {
                    format!("/{tail}")
                } else {
                    tail.to_string()
                };
                (auth, normalized_tail)
            }
            None => (without_fragment, "/".to_string()),
        };

        if authority.is_empty() {
            return Err("URL is missing a host".to_string());
        }
        if authority.contains('@') {
            return Err("URLs with embedded credentials are not allowed".to_string());
        }

        let default_port = if is_https { 443 } else { 80 };
        let (host, port) = if let Some(rest_v6) = authority.strip_prefix('[') {
            let Some((v6_host, after_bracket)) = rest_v6.split_once(']') else {
                return Err("URL contains an unclosed IPv6 host bracket".to_string());
            };
            let port = if after_bracket.is_empty() {
                default_port
            } else if let Some(port_str) = after_bracket.strip_prefix(':') {
                port_str
                    .parse::<u16>()
                    .map_err(|_| format!("invalid URL port: {port_str}"))?
            } else {
                return Err("URL contains invalid characters after IPv6 host".to_string());
            };
            (v6_host.to_string(), port)
        } else if let Some((h, port_str)) = authority.rsplit_once(':') {
            if h.contains(':') {
                return Err("IPv6 URL hosts must be enclosed in brackets".to_string());
            }
            let port = port_str
                .parse::<u16>()
                .map_err(|_| format!("invalid URL port: {port_str}"))?;
            (h.to_string(), port)
        } else {
            (authority.to_string(), default_port)
        };

        if host.is_empty() {
            return Err("URL is missing a host".to_string());
        }
        if is_http && !is_loopback_host(&host) {
            return Err(format!(
                "only https:// URLs are supported (rejected scheme: {scheme}://)"
            ));
        }

        let host_for_url = if host.contains(':') {
            format!("[{host}]")
        } else {
            host.clone()
        };
        let port_suffix = if port == default_port {
            String::new()
        } else {
            format!(":{port}")
        };
        let canonical = format!("{scheme}://{host_for_url}{port_suffix}{path_and_query}");

        Ok(Self {
            scheme,
            host,
            port,
            path_and_query,
            raw: canonical,
        })
    }

    fn resolve_redirect(
        &self,
        location: &str,
        allow_insecure_loopback: bool,
    ) -> Result<Self, String> {
        let loc = location.trim();
        if loc.is_empty() {
            return Err("redirect response contained an empty Location header".to_string());
        }
        if loc.contains("://") {
            return Self::parse(loc, allow_insecure_loopback);
        }
        if let Some(after_slashes) = loc.strip_prefix("//") {
            return Self::parse(
                &format!("{}://{after_slashes}", self.scheme),
                allow_insecure_loopback,
            );
        }
        let host_part = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        let default_port = if self.scheme == "https" { 443 } else { 80 };
        let port_part = if self.port == default_port {
            String::new()
        } else {
            format!(":{}", self.port)
        };
        let combined = if loc.starts_with('/') {
            format!("{}://{host_part}{port_part}{loc}", self.scheme)
        } else if loc.starts_with('?') {
            let base_path = self.path_and_query.split('?').next().unwrap_or("/");
            format!("{}://{host_part}{port_part}{base_path}{loc}", self.scheme)
        } else {
            let base_path = self.path_and_query.split('?').next().unwrap_or("/");
            let dir = match base_path.rfind('/') {
                Some(pos) => &base_path[..=pos],
                None => "/",
            };
            format!("{}://{host_part}{port_part}{dir}{loc}", self.scheme)
        };
        Self::parse(&combined, allow_insecure_loopback)
    }

    fn socket_host(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }
}

fn is_loopback_host(host: &str) -> bool {
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

fn resolve_and_validate_addrs(
    parsed: &ParsedUrl,
    allow_insecure_loopback: bool,
) -> Result<Vec<SocketAddr>, String> {
    if let Ok(ip) = parsed.host.parse::<IpAddr>() {
        if !(allow_insecure_loopback && ip.is_loopback()) {
            validate_ip(ip)?;
        }
        return Ok(vec![SocketAddr::new(ip, parsed.port)]);
    }

    let addrs: Vec<SocketAddr> = (parsed.host.as_str(), parsed.port)
        .to_socket_addrs()
        .map_err(|e| format!("failed to resolve host {}: {e}", parsed.host))?
        .collect();
    if addrs.is_empty() {
        return Err(format!(
            "host {} did not resolve to any address",
            parsed.host
        ));
    }
    for addr in &addrs {
        let ip = addr.ip();
        if !(allow_insecure_loopback && ip.is_loopback()) {
            validate_ip(ip).map_err(|reason| format!("host {} {reason}", parsed.host))?;
        }
    }
    Ok(addrs)
}

fn build_pinned_agent(
    timeout: Duration,
    expected_host: String,
    addrs: Vec<SocketAddr>,
) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(timeout)
        .redirects(0)
        .resolver(move |netloc: &str| {
            if netloc.eq_ignore_ascii_case(&expected_host) {
                Ok(addrs.clone())
            } else {
                Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!("unexpected resolution target: {netloc}"),
                ))
            }
        })
        .build()
}

fn redactor_for_root(root: &Path) -> Result<Redactor, String> {
    Redactor::for_root(root).map_err(|e| {
        format!(
            "failed to initialize secret redactor for {}: {e}",
            root.display()
        )
    })
}

/// Fetches a public HTTPS URL with SSRF protection, manual redirect validation,
/// HTML-to-text extraction, size caps, and secret redaction.
pub fn web_fetch(url: &str) -> Result<String, String> {
    web_fetch_with_config(url, &WebFetchConfig::default(), Path::new("."))
}

/// Fetches a URL using custom [`WebFetchConfig`] and repository root for secret redaction.
pub fn web_fetch_with_config(
    url: &str,
    config: &WebFetchConfig,
    root: &Path,
) -> Result<String, String> {
    let mut current = ParsedUrl::parse(url, config.allow_insecure_loopback)?;
    let redactor = redactor_for_root(root)?;
    let mut redirects = 0usize;

    let response = loop {
        let addrs = resolve_and_validate_addrs(&current, config.allow_insecure_loopback)?;
        let agent = build_pinned_agent(config.timeout, current.socket_host(), addrs);
        let resp = match agent
            .get(&current.raw)
            .set("User-Agent", USER_AGENT)
            .set(
                "Accept",
                "text/html,application/xhtml+xml,text/plain,application/json;q=0.9,*/*;q=0.8",
            )
            .call()
        {
            Ok(resp) => resp,
            Err(ureq::Error::Status(status, _)) => {
                return Err(format!("HTTP {status} fetching {}", current.raw));
            }
            Err(ureq::Error::Transport(t)) => {
                return Err(format!("failed to fetch {}: {t}", current.raw));
            }
        };

        let status = resp.status();
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            redirects += 1;
            if redirects > config.max_redirects {
                return Err(format!(
                    "too many redirects (max {}) fetching {}",
                    config.max_redirects, current.raw
                ));
            }
            let Some(location) = resp.header("location") else {
                return Err(format!(
                    "HTTP {status} redirect missing Location header from {}",
                    current.raw
                ));
            };
            current = current.resolve_redirect(location, config.allow_insecure_loopback)?;
            continue;
        }
        break resp;
    };

    let content_type = response
        .header("content-type")
        .unwrap_or("")
        .to_ascii_lowercase();
    let mut raw_bytes = Vec::new();
    let mut limited = response
        .into_reader()
        .take(config.max_raw_bytes.saturating_add(1) as u64);
    limited
        .read_to_end(&mut raw_bytes)
        .map_err(|e| format!("failed to read response body from {}: {e}", current.raw))?;
    let raw_truncated = raw_bytes.len() > config.max_raw_bytes;
    if raw_truncated {
        raw_bytes.truncate(config.max_raw_bytes);
    }

    let body = String::from_utf8_lossy(&raw_bytes);
    let is_html = content_type.contains("text/html")
        || content_type.contains("application/xhtml")
        || (content_type.is_empty() && looks_like_html(&body));
    let extracted = if is_html {
        html_to_text(&body)
    } else {
        normalize_plain_text(&body)
    };

    let formatted = format_extracted_output(
        &extracted,
        config.max_output_bytes,
        raw_truncated,
        &redactor,
    );
    Ok(formatted)
}

/// Applies HTML-to-text conversion, size capping, and secret redaction for testing or direct use.
pub fn extract_and_sanitize_html(
    html: &str,
    max_output_bytes: usize,
    redactor: &Redactor,
) -> String {
    let text = html_to_text(html);
    format_extracted_output(&text, max_output_bytes, false, redactor)
}

fn format_extracted_output(
    text: &str,
    max_output_bytes: usize,
    raw_truncated: bool,
    redactor: &Redactor,
) -> String {
    let redacted = redactor.apply(text);
    let (capped, output_truncated) = truncate_utf8_bytes(&redacted, max_output_bytes);
    if output_truncated {
        format!("{capped}\n\n[truncated at {max_output_bytes} bytes]")
    } else if raw_truncated {
        format!("{capped}\n\n[source response truncated at {DEFAULT_MAX_RAW_BYTES} bytes]")
    } else {
        capped.to_string()
    }
}

fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> (&str, bool) {
    if s.len() <= max_bytes {
        return (s, false);
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    (&s[..end], true)
}

fn looks_like_html(text: &str) -> bool {
    let prefix: String = text
        .trim_start()
        .chars()
        .take(64)
        .collect::<String>()
        .to_ascii_lowercase();
    prefix.starts_with("<!doctype html")
        || prefix.starts_with("<html")
        || prefix.starts_with("<head")
}

/// Strips `<script>`, `<style>`, `<noscript>`, `<svg>` blocks and HTML tags,
/// decodes common HTML entities, and collapses excess blank lines.
pub fn html_to_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len().min(32 * 1024));
    let bytes = html.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        if bytes[i] == b'<' {
            if html[i..].starts_with("<!--") {
                if let Some(end_rel) = html[i + 4..].find("-->") {
                    i += 4 + end_rel + 3;
                } else {
                    break;
                }
                continue;
            }
            if let Some(end_rel) = html[i..].find('>') {
                let tag_inner = &html[i + 1..i + end_rel];
                let tag_trimmed = tag_inner.trim();
                let is_closing = tag_trimmed.starts_with('/');
                let name_start = if is_closing { 1 } else { 0 };
                let tag_name: String = tag_trimmed[name_start..]
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric())
                    .collect::<String>()
                    .to_ascii_lowercase();

                if !is_closing
                    && matches!(tag_name.as_str(), "script" | "style" | "noscript" | "svg")
                {
                    let is_self_closing = tag_trimmed.ends_with('/');
                    i += end_rel + 1;
                    if !is_self_closing {
                        let closing_pat = format!("</{tag_name}");
                        let remaining_lower = html[i..].to_ascii_lowercase();
                        if let Some(close_pos) = remaining_lower.find(&closing_pat) {
                            let after_close = i + close_pos + closing_pat.len();
                            if let Some(gt_rel) = html[after_close..].find('>') {
                                i = after_close + gt_rel + 1;
                            } else {
                                break;
                            }
                        } else {
                            break;
                        }
                    }
                    continue;
                }

                if tag_name == "li" && !is_closing {
                    out.push_str("\n- ");
                } else if matches!(
                    tag_name.as_str(),
                    "br" | "hr"
                        | "p"
                        | "div"
                        | "h1"
                        | "h2"
                        | "h3"
                        | "h4"
                        | "h5"
                        | "h6"
                        | "li"
                        | "tr"
                        | "blockquote"
                        | "pre"
                        | "section"
                        | "article"
                        | "header"
                        | "footer"
                        | "main"
                        | "nav"
                        | "table"
                        | "ul"
                        | "ol"
                ) {
                    out.push('\n');
                } else if matches!(tag_name.as_str(), "td" | "th") && is_closing {
                    out.push('\t');
                }

                i += end_rel + 1;
                continue;
            }
            out.push('<');
            i += 1;
            continue;
        }

        let next_tag = html[i..].find('<').map(|p| i + p).unwrap_or(len);
        out.push_str(&html[i..next_tag]);
        i = next_tag;
    }

    let decoded = decode_html_entities(&out);
    normalize_plain_text(&decoded)
}

/// Decodes common named and numeric HTML entities.
pub fn decode_html_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after_amp = &rest[amp + 1..];
        let mut matched = false;
        if let Some(semi) = after_amp.find(';') {
            if semi > 0 && semi <= 12 {
                let entity = &after_amp[..semi];
                if let Some(replacement) = decode_single_entity(entity) {
                    out.push_str(&replacement);
                    rest = &after_amp[semi + 1..];
                    matched = true;
                }
            }
        }
        if !matched {
            out.push('&');
            rest = after_amp;
        }
    }
    out.push_str(rest);
    out
}

fn decode_single_entity(entity: &str) -> Option<String> {
    match entity {
        "amp" => Some("&".to_string()),
        "lt" => Some("<".to_string()),
        "gt" => Some(">".to_string()),
        "quot" => Some("\"".to_string()),
        "apos" => Some("'".to_string()),
        "nbsp" => Some(" ".to_string()),
        "ndash" => Some("-".to_string()),
        "mdash" => Some("--".to_string()),
        "hellip" => Some("...".to_string()),
        "copy" => Some("(c)".to_string()),
        _ => {
            if let Some(hex) = entity
                .strip_prefix("#x")
                .or_else(|| entity.strip_prefix("#X"))
            {
                u32::from_str_radix(hex, 16)
                    .ok()
                    .and_then(char::from_u32)
                    .map(|c| c.to_string())
            } else if let Some(dec) = entity.strip_prefix('#') {
                dec.parse::<u32>()
                    .ok()
                    .and_then(char::from_u32)
                    .map(|c| c.to_string())
            } else {
                None
            }
        }
    }
}

fn normalize_plain_text(text: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut blank_run = 0usize;
    for raw_line in text.replace('\r', "\n").lines() {
        let collapsed = collapse_inline_whitespace(raw_line);
        if collapsed.is_empty() {
            if !lines.is_empty() && blank_run == 0 {
                lines.push(String::new());
            }
            blank_run += 1;
        } else {
            blank_run = 0;
            lines.push(collapsed);
        }
    }
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

fn collapse_inline_whitespace(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut prev_space = true;
    for ch in line.chars() {
        if ch.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn lookup_api_key(name: &str) -> Option<String> {
    if let Ok(val) = std::env::var(name) {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    if let Some(env_path) = crate::env_file::default_path() {
        if let Ok(Some(val)) = crate::env_file::get(&env_path, name) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

fn scrub_secret_value(text: &str, secret: Option<&str>) -> String {
    match secret {
        Some(key) if !key.is_empty() => text.replace(key, "[REDACTED]"),
        _ => text.to_string(),
    }
}

/// Searches the web using Brave, Tavily, or zero-key DuckDuckGo HTML fallback.
pub fn web_search(
    query: &str,
    max_results: Option<usize>,
    allowed_domains: Option<Vec<String>>,
) -> Result<String, String> {
    web_search_for_root(query, max_results, allowed_domains, Path::new("."))
}

fn web_search_for_root(
    query: &str,
    max_results: Option<usize>,
    allowed_domains: Option<Vec<String>>,
    root: &Path,
) -> Result<String, String> {
    let trimmed_query = query.trim();
    if trimmed_query.is_empty() {
        return Err("web_search query must not be empty".to_string());
    }
    let redactor = redactor_for_root(root)?;
    let limit = max_results
        .unwrap_or(DEFAULT_SEARCH_MAX_RESULTS)
        .clamp(MIN_SEARCH_MAX_RESULTS, MAX_SEARCH_MAX_RESULTS);
    let normalized_domains = normalize_allowed_domains(allowed_domains);

    let (provider_name, raw_results, secret_used) =
        if let Some(key) = lookup_api_key("BRAVE_SEARCH_API_KEY") {
            let fetch_count = if normalized_domains.is_some() {
                MAX_SEARCH_MAX_RESULTS
            } else {
                limit
            };
            let results = search_brave(trimmed_query, fetch_count, &key)
                .map_err(|e| scrub_secret_value(&e, Some(&key)))?;
            ("brave", results, Some(key))
        } else if let Some(key) = lookup_api_key("TAVILY_API_KEY") {
            let results = search_tavily(trimmed_query, limit, normalized_domains.as_deref(), &key)
                .map_err(|e| scrub_secret_value(&e, Some(&key)))?;
            ("tavily", results, Some(key))
        } else {
            let results = search_duckduckgo(trimmed_query)?;
            ("duckduckgo", results, None)
        };

    let filtered = filter_search_results(raw_results, limit, normalized_domains.as_deref());
    let formatted = format_search_results(trimmed_query, provider_name, &filtered);
    let scrubbed = scrub_secret_value(&formatted, secret_used.as_deref());
    Ok(redactor.apply(&scrubbed))
}

fn search_brave(query: &str, count: usize, api_key: &str) -> Result<Vec<SearchResult>, String> {
    let encoded_q = percent_encode_query(query);
    let url = format!("{BRAVE_SEARCH_ENDPOINT}?q={encoded_q}&count={count}");
    let parsed = ParsedUrl::parse(&url, false)?;
    let addrs = resolve_and_validate_addrs(&parsed, false)?;
    let agent = build_pinned_agent(
        Duration::from_secs(DEFAULT_TIMEOUT_SECS),
        parsed.socket_host(),
        addrs,
    );
    let resp = agent
        .get(&parsed.raw)
        .set("Accept", "application/json")
        .set("X-Subscription-Token", api_key)
        .set("User-Agent", USER_AGENT)
        .call()
        .map_err(|e| match e {
            ureq::Error::Status(code, _) => format!("Brave Search API returned HTTP {code}"),
            ureq::Error::Transport(t) => format!("Brave Search API request failed: {t}"),
        })?;
    let payload: Value = resp
        .into_json()
        .map_err(|e| format!("Brave Search API returned invalid JSON: {e}"))?;
    let mut results = Vec::new();
    if let Some(items) = payload
        .get("web")
        .and_then(|w| w.get("results"))
        .and_then(|r| r.as_array())
    {
        for item in items {
            let title = item
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let url = item
                .get("url")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let snippet = item
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if !url.is_empty() {
                results.push(SearchResult {
                    title: if title.is_empty() { url.clone() } else { title },
                    url,
                    snippet: html_to_text(&snippet),
                });
            }
        }
    }
    Ok(results)
}

fn search_tavily(
    query: &str,
    max_results: usize,
    allowed_domains: Option<&[String]>,
    api_key: &str,
) -> Result<Vec<SearchResult>, String> {
    let parsed = ParsedUrl::parse(TAVILY_SEARCH_ENDPOINT, false)?;
    let addrs = resolve_and_validate_addrs(&parsed, false)?;
    let agent = build_pinned_agent(
        Duration::from_secs(DEFAULT_TIMEOUT_SECS),
        parsed.socket_host(),
        addrs,
    );
    let mut body = json!({
        "api_key": api_key,
        "query": query,
        "max_results": max_results,
    });
    if let Some(domains) = allowed_domains {
        if !domains.is_empty() {
            body["include_domains"] = json!(domains);
        }
    }
    let resp = agent
        .post(&parsed.raw)
        .set("Content-Type", "application/json")
        .set("Accept", "application/json")
        .set("User-Agent", USER_AGENT)
        .send_json(body)
        .map_err(|e| match e {
            ureq::Error::Status(code, _) => format!("Tavily Search API returned HTTP {code}"),
            ureq::Error::Transport(t) => format!("Tavily Search API request failed: {t}"),
        })?;
    let payload: Value = resp
        .into_json()
        .map_err(|e| format!("Tavily Search API returned invalid JSON: {e}"))?;
    let mut results = Vec::new();
    if let Some(items) = payload.get("results").and_then(|r| r.as_array()) {
        for item in items {
            let title = item
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let url = item
                .get("url")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let snippet = item
                .get("content")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if !url.is_empty() {
                results.push(SearchResult {
                    title: if title.is_empty() { url.clone() } else { title },
                    url,
                    snippet: normalize_plain_text(&snippet),
                });
            }
        }
    }
    Ok(results)
}

fn search_duckduckgo(query: &str) -> Result<Vec<SearchResult>, String> {
    let encoded_q = percent_encode_query(query);
    let url = format!("{DUCKDUCKGO_HTML_ENDPOINT}?q={encoded_q}");
    let parsed = ParsedUrl::parse(&url, false)?;
    let addrs = resolve_and_validate_addrs(&parsed, false)?;
    let agent = build_pinned_agent(
        Duration::from_secs(DEFAULT_TIMEOUT_SECS),
        parsed.socket_host(),
        addrs,
    );
    let resp = agent
        .get(&parsed.raw)
        .set("User-Agent", USER_AGENT)
        .set("Accept", "text/html,application/xhtml+xml;q=0.9,*/*;q=0.8")
        .call()
        .map_err(|e| match e {
            ureq::Error::Status(code, _) => format!("DuckDuckGo search returned HTTP {code}"),
            ureq::Error::Transport(t) => format!("DuckDuckGo search request failed: {t}"),
        })?;
    let mut raw = Vec::new();
    resp.into_reader()
        .take(DEFAULT_MAX_RAW_BYTES as u64)
        .read_to_end(&mut raw)
        .map_err(|e| format!("failed to read DuckDuckGo response: {e}"))?;
    let html = String::from_utf8_lossy(&raw);
    Ok(parse_duckduckgo_html(&html))
}

/// Parses DuckDuckGo HTML search results, unwrapping `uddg=` redirect URLs and decoding entities.
pub fn parse_duckduckgo_html(html: &str) -> Vec<SearchResult> {
    let mut results = Vec::new();
    let lower = html.to_ascii_lowercase();
    let mut cursor = 0usize;

    while cursor < html.len() {
        let Some(a_rel) = lower[cursor..].find("<a ") else {
            break;
        };
        let a_start = cursor + a_rel;
        let Some(gt_rel) = html[a_start..].find('>') else {
            break;
        };
        let open_tag = &html[a_start..a_start + gt_rel + 1];
        let tag_end = a_start + gt_rel + 1;

        let is_result_link = extract_html_attr(open_tag, "class")
            .is_some_and(|c| c.split_whitespace().any(|tok| tok == "result__a"));
        if !is_result_link {
            cursor = tag_end;
            continue;
        }

        let Some(close_rel) = lower[tag_end..].find("</a>") else {
            break;
        };
        let title_html = &html[tag_end..tag_end + close_rel];
        let after_title = tag_end + close_rel + 4;

        let raw_href = extract_html_attr(open_tag, "href").unwrap_or_default();
        let cleaned_url = unwrap_duckduckgo_url(&decode_html_entities(&raw_href));
        let title = normalize_plain_text(&html_to_text(title_html));

        let next_result_pos = find_next_result_link_pos(&lower, after_title).unwrap_or(html.len());
        let region = &html[after_title..next_result_pos];
        let snippet = extract_duckduckgo_snippet(region);

        if !cleaned_url.is_empty() && !title.is_empty() {
            results.push(SearchResult {
                title,
                url: cleaned_url,
                snippet,
            });
        }
        cursor = after_title;
    }

    results
}

fn find_next_result_link_pos(lower_html: &str, from: usize) -> Option<usize> {
    let mut pos = from;
    while pos < lower_html.len() {
        let rel = lower_html[pos..].find("<a ")?;
        let start = pos + rel;
        let gt = lower_html[start..].find('>')?;
        let tag = &lower_html[start..start + gt + 1];
        if extract_html_attr(tag, "class")
            .is_some_and(|c| c.split_whitespace().any(|tok| tok == "result__a"))
        {
            return Some(start);
        }
        pos = start + gt + 1;
    }
    None
}

fn extract_duckduckgo_snippet(region: &str) -> String {
    let lower = region.to_ascii_lowercase();
    let mut pos = 0usize;
    while pos < region.len() {
        let Some(lt_rel) = lower[pos..].find('<') else {
            break;
        };
        let start = pos + lt_rel;
        let Some(gt_rel) = region[start..].find('>') else {
            break;
        };
        let open_tag = &region[start..start + gt_rel + 1];
        let after_open = start + gt_rel + 1;
        let is_snippet = extract_html_attr(open_tag, "class")
            .is_some_and(|c| c.split_whitespace().any(|tok| tok == "result__snippet"));
        if is_snippet {
            let tag_name: String = open_tag[1..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric())
                .collect::<String>()
                .to_ascii_lowercase();
            let close_pat = format!("</{tag_name}>");
            if let Some(close_rel) = lower[after_open..].find(&close_pat) {
                let inner = &region[after_open..after_open + close_rel];
                return normalize_plain_text(&html_to_text(inner));
            }
        }
        pos = after_open;
    }
    String::new()
}

fn extract_html_attr(tag: &str, attr_name: &str) -> Option<String> {
    let bytes = tag.as_bytes();
    let mut i = 1;
    while i < bytes.len() && bytes[i].is_ascii_alphanumeric() {
        i += 1;
    }
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] == b'>' {
            break;
        }
        let name_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'>'
        {
            i += 1;
        }
        let name = &tag[name_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let value = if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let quote = bytes[i];
                i += 1;
                let val_start = i;
                while i < bytes.len() && bytes[i] != quote {
                    i += 1;
                }
                let val = &tag[val_start..i];
                if i < bytes.len() {
                    i += 1;
                }
                val
            } else {
                let val_start = i;
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                    i += 1;
                }
                &tag[val_start..i]
            }
        } else {
            ""
        };
        if name.eq_ignore_ascii_case(attr_name) {
            return Some(value.to_string());
        }
    }
    None
}

/// Unwraps DuckDuckGo `/l/?uddg=...` redirect links into their clean destination URL.
pub fn unwrap_duckduckgo_url(raw: &str) -> String {
    let trimmed = raw.trim();
    let candidate = if let Some(rest) = trimmed.strip_prefix("//") {
        format!("https://{rest}")
    } else if trimmed.starts_with('/') {
        format!("https://duckduckgo.com{trimmed}")
    } else {
        trimmed.to_string()
    };

    if let Some((_, query)) = candidate.split_once('?') {
        let query_no_frag = query.split('#').next().unwrap_or(query);
        for pair in query_no_frag.split('&') {
            if let Some(encoded) = pair.strip_prefix("uddg=") {
                let decoded = percent_decode(encoded);
                if !decoded.is_empty() {
                    return decoded;
                }
            }
        }
    }
    candidate
}

fn percent_encode_query(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 2);
    for byte in input.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            b' ' => out.push('+'),
            _ => {
                out.push_str(&format!("%{byte:02X}"));
            }
        }
    }
    out
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                    out.push((hi << 4) | lo);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn normalize_allowed_domains(allowed_domains: Option<Vec<String>>) -> Option<Vec<String>> {
    let domains = allowed_domains?;
    let cleaned: Vec<String> = domains
        .into_iter()
        .map(|d| {
            d.trim()
                .trim_start_matches("*.")
                .trim_start_matches('.')
                .to_ascii_lowercase()
        })
        .filter(|d| !d.is_empty())
        .collect();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

/// Filters search results by optional `allowed_domains` (exact or subdomain match) and caps at `max_results`.
pub fn filter_search_results(
    results: Vec<SearchResult>,
    max_results: usize,
    allowed_domains: Option<&[String]>,
) -> Vec<SearchResult> {
    let limit = max_results.clamp(MIN_SEARCH_MAX_RESULTS, MAX_SEARCH_MAX_RESULTS);
    let cleaned_domains: Option<Vec<String>> = allowed_domains.and_then(|list| {
        let v: Vec<String> = list
            .iter()
            .map(|d| {
                d.trim()
                    .trim_start_matches("*.")
                    .trim_start_matches('.')
                    .to_ascii_lowercase()
            })
            .filter(|d| !d.is_empty())
            .collect();
        if v.is_empty() {
            None
        } else {
            Some(v)
        }
    });

    results
        .into_iter()
        .filter(|res| match &cleaned_domains {
            None => true,
            Some(domains) => extract_url_host(&res.url)
                .is_some_and(|host| host_matches_allowed_domains(&host, domains)),
        })
        .take(limit)
        .collect()
}

fn extract_url_host(raw_url: &str) -> Option<String> {
    let (_, rest) = raw_url.trim().split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let host = if let Some(rest_v6) = host_port.strip_prefix('[') {
        rest_v6.split(']').next()?
    } else {
        host_port.split(':').next()?
    };
    let normalized = host.trim().to_ascii_lowercase();
    if normalized.is_empty() {
        None
    } else {
        Some(normalized)
    }
}

fn host_matches_allowed_domains(host: &str, allowed: &[String]) -> bool {
    let host_lower = host.to_ascii_lowercase();
    allowed.iter().any(|domain| {
        host_lower == *domain
            || (host_lower.len() > domain.len()
                && host_lower.ends_with(domain.as_str())
                && host_lower.as_bytes()[host_lower.len() - domain.len() - 1] == b'.')
    })
}

fn format_search_results(query: &str, provider: &str, results: &[SearchResult]) -> String {
    if results.is_empty() {
        return format!("No web search results for \"{query}\" (provider: {provider}).");
    }
    let mut lines = vec![format!(
        "Web search results for \"{query}\" (provider: {provider}, count: {}):",
        results.len()
    )];
    for (idx, item) in results.iter().enumerate() {
        lines.push(format!("{}. {}", idx + 1, item.title));
        lines.push(format!("   URL: {}", item.url));
        if !item.snippet.is_empty() {
            lines.push(format!("   {}", item.snippet));
        }
    }
    lines.join("\n")
}
