use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use blyte_provider::{Message, Request, UserPart};
use regex::Regex;

use crate::shell;

pub const MIN_SECRET_BYTES: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Redactor {
    pairs: Vec<(String, String)>,
}

enum Piece<'a> {
    Raw(&'a str),
    Literal(&'a str),
    Redacted(&'a str),
}

struct PatternSet {
    redacted_marker: Regex,
    pem_private_key: Regex,
    github_token: Regex,
    aws_access_key: Regex,
    api_key: Regex,
    url_password: Regex,
    bearer_header: Regex,
}

fn patterns() -> &'static PatternSet {
    static PATTERNS: OnceLock<PatternSet> = OnceLock::new();
    PATTERNS.get_or_init(|| PatternSet {
        redacted_marker: Regex::new(r"\[redacted(?: [^\[\]\r\n]+)?\]").unwrap(),
        pem_private_key: Regex::new(
            r"(?s)-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----(?:.*?-----END [A-Z0-9 ]*PRIVATE KEY-----|.*)",
        )
        .unwrap(),
        github_token: Regex::new(
            r"\b(?:gh[pousr]_[A-Za-z0-9_]{20,}|github_pat_[A-Za-z0-9_]{20,})\b",
        )
        .unwrap(),
        aws_access_key: Regex::new(r"\b(?:AKIA|ASIA)[A-Z0-9]{16}\b").unwrap(),
        api_key: Regex::new(
            r"(?:sk-ant-[A-Za-z0-9_-]{16,}|sk-proj-[A-Za-z0-9_-]{16,}|sk_live_[A-Za-z0-9]{16,}|rk_live_[A-Za-z0-9]{16,}|sk-[A-Za-z0-9_-]{20,}|AIza[A-Za-z0-9_-]{35}|xox[baprs]-[A-Za-z0-9_-]{10,})",
        )
        .unwrap(),
        url_password: Regex::new(
            r#"\b([A-Za-z][A-Za-z0-9+.-]*://[^:@/\s"'<>`?#\[\]()]*:)([^\s/@"'<>?#`]+)(@[A-Za-z0-9.\[\]][A-Za-z0-9._\-\[\]:]*)"#,
        )
        .unwrap(),
        bearer_header: Regex::new(
            r#"(?i)\b(authorization[ \t]*:[ \t]*bearer[ \t]+)([^\s"'<>`]{8,})"#,
        )
        .unwrap(),
    })
}

fn is_key_token_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

fn split_preserved_markers<'a>(pieces: Vec<Piece<'a>>, re: &Regex) -> Vec<Piece<'a>> {
    let mut next = Vec::with_capacity(pieces.len());
    for piece in pieces {
        match piece {
            Piece::Raw(s) => {
                let mut cursor = 0;
                for m in re.find_iter(s) {
                    if m.start() > cursor {
                        next.push(Piece::Raw(&s[cursor..m.start()]));
                    }
                    next.push(Piece::Literal(m.as_str()));
                    cursor = m.end();
                }
                if cursor < s.len() {
                    next.push(Piece::Raw(&s[cursor..]));
                }
            }
            other => next.push(other),
        }
    }
    next
}

fn replace_whole_matches<'a>(
    pieces: Vec<Piece<'a>>,
    re: &Regex,
    label: &'static str,
    check_key_bounds: bool,
) -> Vec<Piece<'a>> {
    let mut next = Vec::with_capacity(pieces.len());
    for piece in pieces {
        match piece {
            Piece::Raw(s) => {
                let bytes = s.as_bytes();
                let mut cursor = 0;
                for m in re.find_iter(s) {
                    if check_key_bounds {
                        let left_ok = m.start() == 0 || !is_key_token_char(bytes[m.start() - 1]);
                        let right_ok = m.end() == bytes.len() || !is_key_token_char(bytes[m.end()]);
                        if !left_ok || !right_ok {
                            continue;
                        }
                    }
                    if m.start() > cursor {
                        next.push(Piece::Raw(&s[cursor..m.start()]));
                    }
                    next.push(Piece::Redacted(label));
                    cursor = m.end();
                }
                if cursor < s.len() {
                    next.push(Piece::Raw(&s[cursor..]));
                }
            }
            other => next.push(other),
        }
    }
    next
}

fn replace_capture_group<'a>(
    pieces: Vec<Piece<'a>>,
    re: &Regex,
    group_idx: usize,
    label: &'static str,
) -> Vec<Piece<'a>> {
    let mut next = Vec::with_capacity(pieces.len());
    for piece in pieces {
        match piece {
            Piece::Raw(s) => {
                let mut cursor = 0;
                for caps in re.captures_iter(s) {
                    if let Some(m) = caps.get(group_idx) {
                        if m.start() > cursor {
                            next.push(Piece::Raw(&s[cursor..m.start()]));
                        }
                        next.push(Piece::Redacted(label));
                        cursor = m.end();
                    }
                }
                if cursor < s.len() {
                    next.push(Piece::Raw(&s[cursor..]));
                }
            }
            other => next.push(other),
        }
    }
    next
}

impl Redactor {
    pub fn from_pairs(pairs: Vec<(String, String)>) -> Redactor {
        let mut filtered: Vec<(String, String)> = pairs
            .into_iter()
            .filter(|(_, value)| value.len() >= MIN_SECRET_BYTES)
            .collect();
        filtered.sort_by(|a, b| {
            b.1.len()
                .cmp(&a.1.len())
                .then_with(|| a.1.cmp(&b.1))
                .then_with(|| a.0.cmp(&b.0))
        });
        filtered.dedup_by(|a, b| a.1 == b.1);
        Redactor { pairs: filtered }
    }

    pub fn for_root(root: &Path) -> Result<Redactor, String> {
        let main_checkout = resolve_main_checkout(root)?;
        let mut pairs = Vec::new();
        for &name in shell::HARNESS_ENV {
            if let Some(value) = std::env::var_os(name) {
                pairs.push((name.to_string(), value.to_string_lossy().into_owned()));
            }
        }
        for name in shell::withheld_env() {
            if let Some(value) = std::env::var_os(&name) {
                pairs.push((name, value.to_string_lossy().into_owned()));
            }
        }
        read_env_file(&root.join(".env"), &mut pairs)?;
        if let Some(main_root) = main_checkout.as_deref() {
            if !same_path(main_root, root) {
                read_env_file(&main_root.join(".env"), &mut pairs)?;
            }
        }
        read_mcp_auth_secrets(&mut pairs);
        read_mcp_config_secrets(&mut pairs, root, main_checkout.as_deref());
        Ok(Redactor::from_pairs(pairs))
    }

    pub fn redact_request(&self, req: &Request) -> Request {
        Request {
            system: self.apply(&req.system),
            messages: req
                .messages
                .iter()
                .map(|m| self.redact_message(m))
                .collect(),
            tools: req.tools.clone(),
            max_output_tokens: req.max_output_tokens,
            timeout: req.timeout,
        }
    }

    /// Deterministic fingerprint of this redactor's secret pairs, used to invalidate
    /// per-conversation redaction watermarks whenever the active secret set changes.
    pub fn fingerprint(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.pairs.len().hash(&mut h);
        for (name, value) in &self.pairs {
            name.hash(&mut h);
            value.hash(&mut h);
        }
        h.finish()
    }

    pub fn redact_message(&self, msg: &Message) -> Message {
        match msg {
            Message::User(text) => Message::User(self.apply(text)),
            Message::UserParts(parts) => Message::UserParts(
                parts
                    .iter()
                    .map(|p| match p {
                        UserPart::Text(t) => UserPart::Text(self.apply(t)),
                        UserPart::Image { mime_type, data } => UserPart::Image {
                            mime_type: mime_type.clone(),
                            data: data.clone(),
                        },
                    })
                    .collect(),
            ),
            Message::Assistant(text) => Message::Assistant(self.apply(text)),
            Message::ToolCall {
                id,
                name,
                arguments,
                signature,
            } => Message::ToolCall {
                id: id.clone(),
                name: name.clone(),
                arguments: self.redact_json(arguments),
                signature: signature.clone(),
            },
            Message::ToolResult {
                id,
                name,
                content,
                is_error,
            } => Message::ToolResult {
                id: id.clone(),
                name: name.clone(),
                content: self.apply(content),
                is_error: *is_error,
            },
        }
    }

    pub fn redact_message_in_place(&self, msg: &mut Message) {
        match msg {
            Message::User(text) | Message::Assistant(text) => {
                *text = self.apply(text);
            }
            Message::UserParts(parts) => {
                for p in parts {
                    if let UserPart::Text(t) = p {
                        *t = self.apply(t);
                    }
                }
            }
            Message::ToolCall { arguments, .. } => {
                self.redact_json_in_place(arguments);
            }
            Message::ToolResult { content, .. } => {
                *content = self.apply(content);
            }
        }
    }

    fn redact_json_in_place(&self, val: &mut serde_json::Value) {
        match val {
            serde_json::Value::String(s) => *s = self.apply(s),
            serde_json::Value::Array(items) => {
                for v in items {
                    self.redact_json_in_place(v);
                }
            }
            serde_json::Value::Object(map) => {
                for v in map.values_mut() {
                    self.redact_json_in_place(v);
                }
            }
            _ => {}
        }
    }

    fn redact_json(&self, val: &serde_json::Value) -> serde_json::Value {
        match val {
            serde_json::Value::String(s) => serde_json::Value::String(self.apply(s)),
            serde_json::Value::Array(items) => {
                serde_json::Value::Array(items.iter().map(|v| self.redact_json(v)).collect())
            }
            serde_json::Value::Object(map) => serde_json::Value::Object(
                map.iter()
                    .map(|(k, v)| (k.clone(), self.redact_json(v)))
                    .collect(),
            ),
            other => other.clone(),
        }
    }

    pub fn apply(&self, text: &str) -> String {
        if text.is_empty() {
            return String::new();
        }
        let mut pieces = vec![Piece::Raw(text)];
        for (name, value) in &self.pairs {
            if !pieces
                .iter()
                .any(|p| matches!(p, Piece::Raw(s) if s.contains(value.as_str())))
            {
                continue;
            }
            let mut next = Vec::with_capacity(pieces.len() + 2);
            for piece in pieces {
                match piece {
                    Piece::Redacted(n) => next.push(Piece::Redacted(n)),
                    Piece::Literal(l) => next.push(Piece::Literal(l)),
                    Piece::Raw(s) => {
                        if !s.contains(value.as_str()) {
                            next.push(Piece::Raw(s));
                            continue;
                        }
                        let mut first = true;
                        for part in s.split(value.as_str()) {
                            if !first {
                                next.push(Piece::Redacted(name.as_str()));
                            }
                            first = false;
                            if !part.is_empty() {
                                next.push(Piece::Raw(part));
                            }
                        }
                    }
                }
            }
            pieces = next;
        }
        let p = patterns();
        pieces = split_preserved_markers(pieces, &p.redacted_marker);
        pieces = replace_whole_matches(pieces, &p.pem_private_key, "private key", false);
        pieces = replace_whole_matches(pieces, &p.github_token, "github token", false);
        pieces = replace_whole_matches(pieces, &p.aws_access_key, "aws key", false);
        pieces = replace_whole_matches(pieces, &p.api_key, "api key", true);
        pieces = replace_capture_group(pieces, &p.url_password, 2, "password");
        pieces = replace_capture_group(pieces, &p.bearer_header, 2, "bearer token");

        let mut out = String::with_capacity(text.len());
        for piece in pieces {
            match piece {
                Piece::Raw(s) | Piece::Literal(s) => out.push_str(s),
                Piece::Redacted(name) => {
                    out.push_str("[redacted ");
                    out.push_str(name);
                    out.push(']');
                }
            }
        }
        out
    }
}

const KEY_SECRET_PREFIXES: &[&str] = &[
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "AKIA",
    "ASIA",
    "sk-",
    "sk_live_",
    "rk_live_",
    "AIza",
    "xoxb-",
    "xoxa-",
    "xoxp-",
    "xoxr-",
    "xoxs-",
];

const WORD_SECRET_PREFIXES: &[&str] = &[
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "AKIA",
    "ASIA",
];

fn is_word_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_url_delim(b: u8) -> bool {
    b.is_ascii_whitespace()
        || matches!(
            b,
            b'"' | b'\'' | b'<' | b'>' | b'`' | b'?' | b'#' | b'[' | b']' | b'(' | b')'
        )
}

fn matches_or_prefix_of_any(tok: &str, prefixes: &[&str]) -> bool {
    !tok.is_empty()
        && prefixes
            .iter()
            .any(|p| p.starts_with(tok) || tok.starts_with(p))
}

/// Incremental secret redactor for streamed assistant text chunks.
///
/// Holds back any trailing fragment that could complete a secret pattern or literal secret value
/// on a subsequent chunk so secrets never leak across chunk boundaries, while releasing normal
/// prose immediately.
pub struct StreamingRedactor<'a> {
    redactor: &'a Redactor,
    raw: String,
    emitted: String,
}

impl<'a> StreamingRedactor<'a> {
    pub fn new(redactor: &'a Redactor) -> Self {
        Self {
            redactor,
            raw: String::new(),
            emitted: String::new(),
        }
    }

    /// Resets accumulated state (for example, before retrying a failed model call).
    pub fn reset(&mut self) {
        self.raw.clear();
        self.emitted.clear();
    }

    /// Returns the length in bytes of the raw text buffered so far.
    pub fn raw_len(&self) -> usize {
        self.raw.len()
    }

    /// Replaces the buffered text with a freshly redacted full snapshot, preserving incremental
    /// tracking for any subsequent deltas.
    pub fn replace_snapshot(&mut self, text: &str) -> Option<(String, String)> {
        self.raw.clear();
        self.raw.push_str(text);
        let redacted = self.redactor.apply(&self.raw);
        let safe_end = self.safe_prefix_len(&redacted);
        self.advance(&redacted[..safe_end])
    }

    /// Appends a raw text chunk and returns `(delta, full_redacted_text)` when new safe text is
    /// ready to emit.
    pub fn push(&mut self, chunk: &str) -> Option<(String, String)> {
        if chunk.is_empty() {
            return None;
        }
        self.raw.push_str(chunk);
        let redacted = self.redactor.apply(&self.raw);
        let safe_end = self.safe_prefix_len(&redacted);
        self.advance(&redacted[..safe_end])
    }

    /// Flushes any remaining held-back tail at the end of a completed stream.
    pub fn finish(&mut self) -> Option<(String, String)> {
        if self.raw.is_empty() {
            return None;
        }
        let redacted = self.redactor.apply(&self.raw);
        self.advance(&redacted)
    }

    fn advance(&mut self, safe: &str) -> Option<(String, String)> {
        if safe == self.emitted {
            return None;
        }
        if let Some(delta) = safe.strip_prefix(&self.emitted) {
            if delta.is_empty() {
                return None;
            }
            let delta = delta.to_string();
            self.emitted.push_str(&delta);
            Some((delta, self.emitted.clone()))
        } else {
            self.emitted.clear();
            self.emitted.push_str(safe);
            Some((String::new(), self.emitted.clone()))
        }
    }

    fn safe_prefix_len(&self, redacted: &str) -> usize {
        let mut safe_end = redacted.len();
        let bytes = redacted.as_bytes();

        for (_, val) in &self.redactor.pairs {
            let vbytes = val.as_bytes();
            let max_k = vbytes.len().saturating_sub(1).min(bytes.len());
            for k in (1..=max_k).rev() {
                if !val.is_char_boundary(k) {
                    continue;
                }
                if bytes.ends_with(&vbytes[..k]) {
                    safe_end = safe_end.min(bytes.len() - k);
                    break;
                }
            }
        }

        const PEM_PREFIX: &str = "-----BEGIN ";
        if let Some(abs) = redacted.rfind("-----BEGIN") {
            safe_end = safe_end.min(abs);
        } else {
            for k in (1..PEM_PREFIX.len().min(bytes.len() + 1)).rev() {
                if bytes.ends_with(&PEM_PREFIX.as_bytes()[..k]) {
                    safe_end = safe_end.min(bytes.len() - k);
                    break;
                }
            }
        }

        let key_tok_start = bytes
            .iter()
            .rposition(|&b| !is_key_token_char(b))
            .map_or(0, |i| i + 1);
        if matches_or_prefix_of_any(&redacted[key_tok_start..], KEY_SECRET_PREFIXES) {
            safe_end = safe_end.min(key_tok_start);
        }

        let word_tok_start = bytes
            .iter()
            .rposition(|&b| !is_word_char(b))
            .map_or(0, |i| i + 1);
        if matches_or_prefix_of_any(&redacted[word_tok_start..], WORD_SECRET_PREFIXES) {
            safe_end = safe_end.min(word_tok_start);
        }

        let url_start = bytes
            .iter()
            .rposition(|&b| is_url_delim(b))
            .map_or(0, |i| i + 1);
        let url_tail = &redacted[url_start..];
        if let Some(scheme_sep) = url_tail.find("://") {
            let after_scheme = &url_tail[scheme_sep + 3..];
            if let Some(colon_rel) = after_scheme.find(':') {
                let pass_start = url_start + scheme_sep + 3 + colon_rel + 1;
                if !redacted[pass_start..].starts_with("[redacted password]") {
                    safe_end = safe_end.min(pass_start);
                }
            }
        }

        let line_start = bytes
            .iter()
            .rposition(|&b| b == b'\n' || b == b'\r')
            .map_or(0, |i| i + 1);
        let line_tail = &redacted[line_start..];
        let lower = line_tail.to_ascii_lowercase();
        if let Some(auth_rel) = lower.rfind("authorization") {
            let left_ok = auth_rel == 0 || !is_word_char(lower.as_bytes()[auth_rel - 1]);
            if left_ok {
                let rest = &lower[auth_rel + "authorization".len()..];
                let rest_trim = rest.trim_start_matches([' ', '\t']);
                if let Some(after_colon) = rest_trim.strip_prefix(':') {
                    let after_colon_trim = after_colon.trim_start_matches([' ', '\t']);
                    if let Some(after_bearer) = after_colon_trim.strip_prefix("bearer") {
                        let ws_len = after_bearer
                            .bytes()
                            .take_while(|&b| b == b' ' || b == b'\t')
                            .count();
                        if ws_len > 0 {
                            let token_part = &after_bearer[ws_len..];
                            let token_abs = redacted.len() - token_part.len();
                            let has_delim = token_part.bytes().any(|b| {
                                b.is_ascii_whitespace()
                                    || matches!(b, b'"' | b'\'' | b'<' | b'>' | b'`')
                            });
                            if !has_delim
                                && !redacted[token_abs..].starts_with("[redacted bearer token]")
                            {
                                safe_end = safe_end.min(token_abs);
                            }
                        }
                    }
                }
            }
        }

        while safe_end > 0 && !redacted.is_char_boundary(safe_end) {
            safe_end -= 1;
        }
        safe_end
    }
}

fn in_git_tree(root: &Path) -> Result<bool, String> {
    if std::env::var_os("GIT_DIR").is_some() {
        return Ok(true);
    }
    let abs_root =
        std::path::absolute(root).map_err(|e| format!("cannot resolve {}: {e}", root.display()))?;
    Ok(abs_root
        .ancestors()
        .any(|dir| std::fs::symlink_metadata(dir.join(".git")).is_ok()))
}

fn resolve_main_checkout(root: &Path) -> Result<Option<PathBuf>, String> {
    if !in_git_tree(root)? {
        return Ok(None);
    }
    let output = Command::new("git")
        .args(["-C"])
        .arg(root)
        .args(["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .output()
        .map_err(|e| format!("cannot run git rev-parse in {}: {e}", root.display()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        if stderr.contains("not a git repository (or any") {
            return Ok(None);
        }
        return Err(format!(
            "git rev-parse --git-common-dir failed in {}: {}",
            root.display(),
            stderr.trim()
        ));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text
        .lines()
        .map(str::trim)
        .find(|s| !s.is_empty())
        .ok_or_else(|| {
            format!(
                "git rev-parse --git-common-dir returned empty output in {}",
                root.display()
            )
        })?;
    let common_dir = Path::new(line);
    if common_dir.file_name() == Some(OsStr::new(".git")) {
        if let Some(main_root) = common_dir.parent() {
            return Ok(Some(main_root.to_path_buf()));
        }
    }
    Ok(None)
}

fn mcp_config_dir() -> Option<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
        if !xdg.is_empty() {
            return Some(PathBuf::from(xdg).join("blyte"));
        }
    }
    let home = std::env::var_os("HOME").filter(|h| !h.is_empty())?;
    Some(PathBuf::from(home).join(".config").join("blyte"))
}

fn mcp_auth_file_path() -> Option<PathBuf> {
    Some(mcp_config_dir()?.join("mcp-auth.json"))
}

fn read_mcp_config_secrets(
    pairs: &mut Vec<(String, String)>,
    root: &Path,
    main_checkout: Option<&Path>,
) {
    let mut config_paths = Vec::new();
    let mut blyte_env = std::collections::BTreeMap::new();
    if let Some(dir) = mcp_config_dir() {
        if let Ok(text) = std::fs::read_to_string(dir.join("env")) {
            for (k, v) in parse_env_file(&text) {
                blyte_env.insert(k, v);
            }
        }
        config_paths.push(dir.join("mcp.json"));
    }
    config_paths.push(root.join(".mcp.json"));
    if let Some(main_root) = main_checkout {
        if !same_path(main_root, root) {
            config_paths.push(main_root.join(".mcp.json"));
        }
    }
    for path in config_paths {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(doc) = serde_json::from_str::<serde_json::Value>(&text) else {
            continue;
        };
        let Some(servers) = doc.get("mcpServers").and_then(|v| v.as_object()) else {
            continue;
        };
        for (server_name, entry) in servers {
            let Some(secret_raw) = entry
                .get("oauth")
                .and_then(|v| v.get("client_secret"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let label = format!("MCP_CLIENT_SECRET_{server_name}");
            if let Some(expanded) = expand_simple_env_vars(secret_raw, &blyte_env) {
                if !expanded.is_empty() {
                    pairs.push((label.clone(), expanded));
                }
            }
            if !secret_raw.contains("${") {
                pairs.push((label, secret_raw.to_string()));
            }
        }
    }
}

fn expand_simple_env_vars(
    input: &str,
    fallback_env: &std::collections::BTreeMap<String, String>,
) -> Option<String> {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(idx) = rest.find("${") {
        out.push_str(&rest[..idx]);
        let after_open = &rest[idx + 2..];
        let end = after_open.find('}')?;
        let var_name = &after_open[..end];
        let val = std::env::var(var_name)
            .ok()
            .or_else(|| fallback_env.get(var_name).cloned())?;
        out.push_str(&val);
        rest = &after_open[end + 1..];
    }
    out.push_str(rest);
    Some(out)
}

fn read_mcp_auth_secrets(pairs: &mut Vec<(String, String)>) {
    let Some(path) = mcp_auth_file_path() else {
        return;
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return;
    };
    let Ok(root) = serde_json::from_str::<serde_json::Value>(&text) else {
        return;
    };
    let Some(servers) = root.get("servers").and_then(|v| v.as_object()) else {
        return;
    };
    for (server_name, entry) in servers {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        for (field, suffix) in [
            ("access_token", "MCP_ACCESS_TOKEN"),
            ("refresh_token", "MCP_REFRESH_TOKEN"),
            ("client_secret", "MCP_CLIENT_SECRET"),
        ] {
            if let Some(val) = obj.get(field).and_then(|v| v.as_str()) {
                if !val.is_empty() {
                    pairs.push((format!("{suffix}_{server_name}"), val.to_string()));
                }
            }
        }
    }
}

fn read_env_file(env_path: &Path, pairs: &mut Vec<(String, String)>) -> Result<(), String> {
    match std::fs::read_to_string(env_path) {
        Ok(text) => {
            for (name, value) in parse_env_file(&text) {
                if shell::credential_like(&name, &value) {
                    pairs.push((name, value));
                }
            }
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if std::fs::symlink_metadata(env_path).is_ok() {
                return Err(format!("cannot read {}: {e}", env_path.display()));
            }
            Ok(())
        }
        Err(e) => Err(format!("cannot read {}: {e}", env_path.display())),
    }
}

fn same_path(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => a == b,
    }
}

pub fn parse_env_file(text: &str) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = if let Some(rest) = line.strip_prefix("export ") {
            rest.trim_start()
        } else if let Some(rest) = line.strip_prefix("export\t") {
            rest.trim_start()
        } else {
            line
        };
        let Some((raw_name, raw_val)) = line.split_once('=') else {
            continue;
        };
        let name = raw_name.trim();
        if name.is_empty() {
            continue;
        }
        let val = raw_val.trim();
        let unquoted = if val.len() >= 2
            && ((val.starts_with('"') && val.ends_with('"'))
                || (val.starts_with('\'') && val.ends_with('\'')))
        {
            &val[1..val.len() - 1]
        } else {
            val
        };
        pairs.push((name.to_string(), unquoted.to_string()));
    }
    pairs
}
