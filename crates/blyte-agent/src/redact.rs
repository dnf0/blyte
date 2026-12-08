use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use blyte_provider::{Message, Request, UserPart};
use regex::Regex;

use crate::shell;

pub const MIN_SECRET_BYTES: usize = 8;
const MIN_OPAQUE_SECRET_BYTES: usize = 20;
const MAX_OPAQUE_SECRET_BYTES: usize = 4096;

const B64_STD: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const B64_URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Redactor {
    pairs: Vec<(String, String)>,
    encoded_pairs: Vec<(String, String)>,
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
    github_token_unbounded: Regex,
    aws_access_key: Regex,
    aws_access_key_unbounded: Regex,
    api_key: Regex,
    url_password: Regex,
    bearer_header: Regex,
    hex_blob: Regex,
    b64_std_blob: Regex,
    b64_url_blob: Regex,
    secret_assignment: Regex,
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
        github_token_unbounded: Regex::new(
            r"(?:gh[pousr]_[A-Za-z0-9_]{20,}|github_pat_[A-Za-z0-9_]{20,})",
        )
        .unwrap(),
        aws_access_key: Regex::new(r"\b(?:AKIA|ASIA)[A-Z0-9]{16}\b").unwrap(),
        aws_access_key_unbounded: Regex::new(r"(?:AKIA|ASIA)[A-Z0-9]{16}").unwrap(),
        api_key: Regex::new(
            r"(?:sk-ant-[A-Za-z0-9_-]{16,}|sk-proj-[A-Za-z0-9_-]{16,}|sk_live_[A-Za-z0-9]{16,}|rk_live_[A-Za-z0-9]{16,}|sk-[A-Za-z0-9_-]{20,}|AIza[A-Za-z0-9_-]{35}|xox[baprs]-[A-Za-z0-9_-]{10,})",
        )
        .unwrap(),
        url_password: Regex::new(
            r#"\b([A-Za-z][A-Za-z0-9+.-]*://[^:@/\s"'<>`?#\[\]()]*:)([^\s/@"'<>?#`]+)(@[A-Za-z0-9.\[\]][A-Za-z0-9._\-\[\]:]*)"#,
        )
        .unwrap(),
        bearer_header: Regex::new(
            r#"(?i)\b((?:proxy-)?authorization[ \t]*:[ \t]*bearer[ \t]+)([^\s"'<>`]{8,})"#,
        )
        .unwrap(),
        hex_blob: Regex::new(r"\b(?:0[xX])?([0-9a-fA-F]{16,})\b").unwrap(),
        b64_std_blob: Regex::new(r"[A-Za-z0-9+/]{12,}={0,2}").unwrap(),
        b64_url_blob: Regex::new(r"[A-Za-z0-9_-]{12,}={0,2}").unwrap(),
        secret_assignment: Regex::new(
            r#"(?:^|[^A-Za-z0-9_.-])(?:"([A-Za-z][A-Za-z0-9_.-]{2,63})"|'([A-Za-z][A-Za-z0-9_.-]{2,63})'|([A-Za-z][A-Za-z0-9_.-]{2,63}))[ \t]*(:=|:|=)[ \t]*(?:"([^\s"'\\\r\n]{20,})|'([^\s"'\\\r\n]{20,})|([^\s"'`<>\\,;(){}\[\]&]{20,}))"#,
        )
        .unwrap(),
    })
}

fn encode_base64(input: &[u8], alphabet: &[u8; 64], pad: bool) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(alphabet[((triple >> 18) & 0x3F) as usize] as char);
        out.push(alphabet[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(alphabet[((triple >> 6) & 0x3F) as usize] as char);
        } else if pad {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(alphabet[(triple & 0x3F) as usize] as char);
        } else if pad {
            out.push('=');
        }
    }
    out
}

fn decode_base64_char(b: u8, url_safe: bool) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' if !url_safe => Some(62),
        b'/' if !url_safe => Some(63),
        b'-' if url_safe => Some(62),
        b'_' if url_safe => Some(63),
        _ => None,
    }
}

fn decode_base64(input: &str, url_safe: bool) -> Option<Vec<u8>> {
    let bytes = input.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let pad = bytes.iter().rev().take_while(|&&b| b == b'=').count();
    if pad > 2 {
        return None;
    }
    if pad > 0 && !bytes.len().is_multiple_of(4) {
        return None;
    }
    let data = &bytes[..bytes.len() - pad];
    if data.is_empty() || data.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity((data.len() * 3) / 4);
    let (chunks, rem) = data.as_chunks::<4>();
    for chunk in chunks {
        let v0 = decode_base64_char(chunk[0], url_safe)? as u32;
        let v1 = decode_base64_char(chunk[1], url_safe)? as u32;
        let v2 = decode_base64_char(chunk[2], url_safe)? as u32;
        let v3 = decode_base64_char(chunk[3], url_safe)? as u32;
        let triple = (v0 << 18) | (v1 << 12) | (v2 << 6) | v3;
        out.push(((triple >> 16) & 0xFF) as u8);
        out.push(((triple >> 8) & 0xFF) as u8);
        out.push((triple & 0xFF) as u8);
    }
    match rem.len() {
        0 => {}
        2 => {
            let v0 = decode_base64_char(rem[0], url_safe)? as u32;
            let v1 = decode_base64_char(rem[1], url_safe)? as u32;
            if (v1 & 0x0F) != 0 {
                return None;
            }
            out.push((((v0 << 2) | (v1 >> 4)) & 0xFF) as u8);
        }
        3 => {
            let v0 = decode_base64_char(rem[0], url_safe)? as u32;
            let v1 = decode_base64_char(rem[1], url_safe)? as u32;
            let v2 = decode_base64_char(rem[2], url_safe)? as u32;
            if (v2 & 0x03) != 0 {
                return None;
            }
            let triple = (v0 << 18) | (v1 << 12) | (v2 << 6);
            out.push(((triple >> 16) & 0xFF) as u8);
            out.push(((triple >> 8) & 0xFF) as u8);
        }
        _ => return None,
    }
    Some(out)
}

fn encode_hex(input: &[u8], upper: bool) -> String {
    const LOWER: &[u8; 16] = b"0123456789abcdef";
    const UPPER: &[u8; 16] = b"0123456789ABCDEF";
    let table = if upper { UPPER } else { LOWER };
    let mut out = String::with_capacity(input.len() * 2);
    for &b in input {
        out.push(table[(b >> 4) as usize] as char);
        out.push(table[(b & 0x0F) as usize] as char);
    }
    out
}

fn decode_hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn decode_hex(input: &str) -> Option<Vec<u8>> {
    let bytes = input.as_bytes();
    if bytes.is_empty() || !bytes.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.as_chunks::<2>().0 {
        let hi = decode_hex_nibble(pair[0])?;
        let lo = decode_hex_nibble(pair[1])?;
        out.push((hi << 4) | lo);
    }
    Some(out)
}

fn precompute_encoded_pairs(pairs: &[(String, String)]) -> Vec<(String, String)> {
    let mut encoded = Vec::with_capacity(pairs.len() * 6);
    for (name, value) in pairs {
        let bytes = value.as_bytes();
        encoded.push((name.clone(), encode_base64(bytes, B64_STD, true)));
        encoded.push((name.clone(), encode_base64(bytes, B64_STD, false)));
        encoded.push((name.clone(), encode_base64(bytes, B64_URL, true)));
        encoded.push((name.clone(), encode_base64(bytes, B64_URL, false)));
        encoded.push((name.clone(), encode_hex(bytes, false)));
        encoded.push((name.clone(), encode_hex(bytes, true)));
    }
    encoded.sort_by(|a, b| {
        b.1.len()
            .cmp(&a.1.len())
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.0.cmp(&b.0))
    });
    encoded.dedup_by(|a, b| a.1 == b.1);
    encoded
}

fn is_key_token_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

struct CompactedLines {
    text: String,
    orig_pos: Vec<usize>,
    breaks: Vec<(usize, bool)>,
}

fn compact_line_breaks(s: &str) -> CompactedLines {
    let bytes = s.as_bytes();
    let mut text = String::with_capacity(s.len());
    let mut orig_pos = Vec::with_capacity(s.len());
    let mut breaks = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let (had_backslash, nl_start) = if bytes[i] == b'\\'
            && i + 1 < bytes.len()
            && (bytes[i + 1] == b'\n'
                || (bytes[i + 1] == b'\r' && i + 2 < bytes.len() && bytes[i + 2] == b'\n'))
        {
            (true, i + 1)
        } else if bytes[i] == b'\n'
            || (bytes[i] == b'\r' && i + 1 < bytes.len() && bytes[i + 1] == b'\n')
        {
            (false, i)
        } else {
            let ch_len = s[i..].chars().next().map_or(1, char::len_utf8);
            let end = i + ch_len;
            text.push_str(&s[i..end]);
            for pos in i..end {
                orig_pos.push(pos);
            }
            i = end;
            continue;
        };

        let after_nl = if bytes[nl_start] == b'\r' {
            nl_start + 2
        } else {
            nl_start + 1
        };
        let mut j = after_nl;
        while j < bytes.len() && (bytes[j] == b' ' || bytes[j] == b'\t') {
            j += 1;
        }
        let is_blank_or_eof = j >= bytes.len() || bytes[j] == b'\n' || bytes[j] == b'\r';
        if is_blank_or_eof || text.is_empty() || text.ends_with('\n') {
            text.push('\n');
            orig_pos.push(nl_start);
            i = after_nl;
        } else {
            breaks.push((text.len(), had_backslash));
            i = j;
        }
    }
    CompactedLines {
        text,
        orig_pos,
        breaks,
    }
}

fn apply_spans<'a>(s: &'a str, mut spans: Vec<(usize, usize, &'a str)>, out: &mut Vec<Piece<'a>>) {
    spans.sort_by_key(|&(start, _, _)| start);
    let mut cursor = 0;
    for (start, end, label) in spans {
        if start < cursor {
            continue;
        }
        if start > cursor {
            out.push(Piece::Raw(&s[cursor..start]));
        }
        out.push(Piece::Redacted(label));
        cursor = end;
    }
    if cursor < s.len() {
        out.push(Piece::Raw(&s[cursor..]));
    }
}

fn replace_literals<'a>(pieces: Vec<Piece<'a>>, needles: &'a [(String, String)]) -> Vec<Piece<'a>> {
    let mut pieces = pieces;
    for (name, value) in needles {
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
    pieces
}

fn replace_line_split_literals<'a>(
    pieces: Vec<Piece<'a>>,
    needles: &'a [(String, String)],
) -> Vec<Piece<'a>> {
    if needles.is_empty()
        || !pieces
            .iter()
            .any(|p| matches!(p, Piece::Raw(s) if s.contains('\n') || s.contains('\r')))
    {
        return pieces;
    }
    let mut next = Vec::with_capacity(pieces.len());
    for piece in pieces {
        match piece {
            Piece::Raw(s) if s.contains('\n') || s.contains('\r') => {
                let compacted = compact_line_breaks(s);
                if compacted.breaks.is_empty() {
                    next.push(Piece::Raw(s));
                    continue;
                }
                let mut accepted: Vec<(usize, usize, &'a str)> = Vec::new();
                for (name, value) in needles {
                    if value.contains('\n')
                        || value.contains('\r')
                        || value.len() > compacted.text.len()
                    {
                        continue;
                    }
                    let mut search_from = 0;
                    while let Some(rel) = compacted.text[search_from..].find(value.as_str()) {
                        let cs = search_from + rel;
                        let ce = cs + value.len();
                        let orig_start = compacted.orig_pos[cs];
                        let orig_end = compacted.orig_pos[ce - 1] + 1;
                        if orig_end - orig_start > ce - cs
                            && !accepted
                                .iter()
                                .any(|&(a, b, _)| orig_start < b && a < orig_end)
                        {
                            accepted.push((orig_start, orig_end, name.as_str()));
                            search_from = ce;
                        } else {
                            search_from = cs + 1;
                            while search_from < compacted.text.len()
                                && !compacted.text.is_char_boundary(search_from)
                            {
                                search_from += 1;
                            }
                        }
                    }
                }
                if accepted.is_empty() {
                    next.push(Piece::Raw(s));
                } else {
                    apply_spans(s, accepted, &mut next);
                }
            }
            other => next.push(other),
        }
    }
    next
}

fn is_continuation_tail(orig: &str, seg_text: &str, orig_seg_end: usize) -> bool {
    let bytes = orig.as_bytes();
    let rest_on_line = &bytes[orig_seg_end..];
    let mut k = 0;
    while k < rest_on_line.len() && (rest_on_line[k] == b' ' || rest_on_line[k] == b'\t') {
        k += 1;
    }
    if k < rest_on_line.len() && matches!(rest_on_line[k], b'=' | b':' | b'(') {
        return false;
    }
    let line_end = rest_on_line
        .iter()
        .position(|&b| b == b'\n' || b == b'\r')
        .unwrap_or(rest_on_line.len());
    let trailing = &rest_on_line[..line_end];
    let only_closers = trailing.iter().all(|&b| {
        b == b' '
            || b == b'\t'
            || matches!(
                b,
                b'"' | b'\'' | b',' | b';' | b')' | b']' | b'}' | b'\\' | b'!'
            )
    });
    if !only_closers {
        return false;
    }
    let has_digit = seg_text.bytes().any(|b| b.is_ascii_digit());
    let has_upper = seg_text.bytes().any(|b| b.is_ascii_uppercase());
    let has_lower = seg_text.bytes().any(|b| b.is_ascii_lowercase());
    let has_sym = seg_text.bytes().any(|b| b == b'_' || b == b'-');
    has_digit || (has_upper && has_lower) || has_sym || (seg_text.len() >= 12 && !has_lower)
}

fn replace_line_split_pattern<'a>(
    pieces: Vec<Piece<'a>>,
    re: &Regex,
    label: &'static str,
    use_key_bounds: bool,
) -> Vec<Piece<'a>> {
    if !pieces
        .iter()
        .any(|p| matches!(p, Piece::Raw(s) if s.contains('\n') || s.contains('\r')))
    {
        return pieces;
    }
    let mut next = Vec::with_capacity(pieces.len());
    for piece in pieces {
        match piece {
            Piece::Raw(s) if s.contains('\n') || s.contains('\r') => {
                let compacted = compact_line_breaks(s);
                if compacted.breaks.is_empty() {
                    next.push(Piece::Raw(s));
                    continue;
                }
                let orig_bytes = s.as_bytes();
                let mut accepted: Vec<(usize, usize, &'a str)> = Vec::new();
                for m in re.find_iter(&compacted.text) {
                    let cs = m.start();
                    let ce = m.end();
                    let orig_start = compacted.orig_pos[cs];
                    let left_ok = orig_start == 0
                        || if use_key_bounds {
                            !is_key_token_char(orig_bytes[orig_start - 1])
                        } else {
                            !is_word_char(orig_bytes[orig_start - 1])
                        };
                    if !left_ok {
                        continue;
                    }
                    let inner_breaks: Vec<(usize, bool)> = compacted
                        .breaks
                        .iter()
                        .copied()
                        .filter(|&(b, _)| b > cs && b < ce)
                        .collect();
                    if inner_breaks.is_empty() {
                        continue;
                    }
                    let first_break = inner_breaks[0].0;
                    let mut accepted_end = first_break;
                    for idx in 0..inner_breaks.len() {
                        let (b_pos, had_backslash) = inner_breaks[idx];
                        let seg_end = inner_breaks.get(idx + 1).map_or(ce, |&(next_b, _)| next_b);
                        let orig_seg_end = compacted.orig_pos[seg_end - 1] + 1;
                        if had_backslash {
                            accepted_end = seg_end;
                            continue;
                        }
                        let already_full = re
                            .find(&compacted.text[cs..accepted_end])
                            .is_some_and(|fm| fm.start() == 0 && fm.end() == accepted_end - cs);
                        if !already_full {
                            let rest_after = &orig_bytes[orig_seg_end..];
                            let mut k = 0;
                            while k < rest_after.len()
                                && (rest_after[k] == b' ' || rest_after[k] == b'\t')
                            {
                                k += 1;
                            }
                            if k < rest_after.len() && matches!(rest_after[k], b'=' | b':') {
                                break;
                            }
                            accepted_end = seg_end;
                        } else if is_continuation_tail(
                            s,
                            &compacted.text[b_pos..seg_end],
                            orig_seg_end,
                        ) {
                            accepted_end = seg_end;
                        } else {
                            break;
                        }
                    }
                    if accepted_end <= first_break {
                        continue;
                    }
                    let valid_full = re
                        .find(&compacted.text[cs..accepted_end])
                        .is_some_and(|fm| fm.start() == 0 && fm.end() == accepted_end - cs);
                    if !valid_full {
                        continue;
                    }
                    let orig_end = compacted.orig_pos[accepted_end - 1] + 1;
                    let right_ok = orig_end == orig_bytes.len()
                        || if use_key_bounds {
                            !is_key_token_char(orig_bytes[orig_end])
                        } else {
                            !is_word_char(orig_bytes[orig_end])
                        };
                    if !right_ok {
                        continue;
                    }
                    if !accepted
                        .iter()
                        .any(|&(a, b, _)| orig_start < b && a < orig_end)
                    {
                        accepted.push((orig_start, orig_end, label));
                    }
                }
                if accepted.is_empty() {
                    next.push(Piece::Raw(s));
                } else {
                    apply_spans(s, accepted, &mut next);
                }
            }
            other => next.push(other),
        }
    }
    next
}

fn has_bounded_match(re: &Regex, text: &str) -> bool {
    let bytes = text.as_bytes();
    re.find_iter(text).any(|m| {
        let left_ok = m.start() == 0 || !is_key_token_char(bytes[m.start() - 1]);
        let right_ok = m.end() == bytes.len() || !is_key_token_char(bytes[m.end()]);
        left_ok && right_ok
    })
}

fn has_non_placeholder_bearer(re: &Regex, text: &str) -> bool {
    re.captures_iter(text)
        .filter_map(|caps| caps.get(2))
        .any(|m| !is_placeholder_value(m.as_str()))
}

fn decoded_secret_label<'a>(
    pairs: &'a [(String, String)],
    decoded: &str,
    known_only: bool,
) -> Option<&'a str> {
    for (name, value) in pairs {
        if decoded.contains(value.as_str()) {
            return Some(name.as_str());
        }
    }
    if known_only {
        return None;
    }
    let p = patterns();
    if p.pem_private_key.is_match(decoded)
        || p.github_token.is_match(decoded)
        || p.aws_access_key.is_match(decoded)
        || has_bounded_match(&p.api_key, decoded)
        || p.url_password.is_match(decoded)
        || has_non_placeholder_bearer(&p.bearer_header, decoded)
    {
        return Some("encoded secret");
    }
    None
}

fn try_decode_and_classify<'a>(
    pairs: &'a [(String, String)],
    blob: &str,
    mode: EncodedMode,
    known_only: bool,
) -> Option<&'a str> {
    let bytes = match mode {
        EncodedMode::Hex => decode_hex(blob)?,
        EncodedMode::Base64Std => decode_base64(blob, false)?,
        EncodedMode::Base64Url => decode_base64(blob, true)?,
    };
    let decoded = std::str::from_utf8(&bytes).ok()?;
    decoded_secret_label(pairs, decoded, known_only)
}

#[derive(Copy, Clone)]
enum EncodedMode {
    Hex,
    Base64Std,
    Base64Url,
}

fn replace_encoded_blobs<'a>(
    pieces: Vec<Piece<'a>>,
    pairs: &'a [(String, String)],
    re: &Regex,
    group_idx: usize,
    mode: EncodedMode,
    known_only: bool,
) -> Vec<Piece<'a>> {
    let mut next = Vec::with_capacity(pieces.len());
    for piece in pieces {
        match piece {
            Piece::Raw(s) => {
                let mut cursor = 0;
                for caps in re.captures_iter(s) {
                    let Some(m) = caps.get(group_idx) else {
                        continue;
                    };
                    let Some(label) = try_decode_and_classify(pairs, m.as_str(), mode, known_only)
                    else {
                        continue;
                    };
                    let whole = caps.get(0).unwrap_or(m);
                    let replace_start = if matches!(mode, EncodedMode::Hex) {
                        whole.start()
                    } else {
                        m.start()
                    };
                    let replace_end = if matches!(mode, EncodedMode::Hex) {
                        whole.end()
                    } else {
                        m.end()
                    };
                    if replace_start < cursor {
                        continue;
                    }
                    if replace_start > cursor {
                        next.push(Piece::Raw(&s[cursor..replace_start]));
                    }
                    next.push(Piece::Redacted(label));
                    cursor = replace_end;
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

fn is_b64_std_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'+' || b == b'/' || b == b'='
}

fn is_b64_url_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'='
}

fn is_hex_byte(b: u8) -> bool {
    b.is_ascii_hexdigit()
}

fn line_token_span(line: &str, pred: fn(u8) -> bool, from_end: bool) -> Option<(usize, usize)> {
    let bytes = line.as_bytes();
    let trimmed_end = bytes
        .iter()
        .rposition(|&b| b != b' ' && b != b'\t' && b != b'\r')
        .map_or(0, |i| i + 1);
    let content_end = if trimmed_end > 0 && bytes[trimmed_end - 1] == b'\\' {
        trimmed_end - 1
    } else {
        trimmed_end
    };
    if from_end {
        if content_end == 0 || !pred(bytes[content_end - 1]) {
            return None;
        }
        let mut start = content_end;
        while start > 0 && pred(bytes[start - 1]) {
            start -= 1;
        }
        Some((start, content_end))
    } else {
        let mut start = 0;
        while start < content_end && (bytes[start] == b' ' || bytes[start] == b'\t') {
            start += 1;
        }
        if start >= content_end || !pred(bytes[start]) {
            return None;
        }
        let mut end = start;
        while end < content_end && pred(bytes[end]) {
            end += 1;
        }
        Some((start, end))
    }
}

fn replace_multiline_encoded_blobs<'a>(
    pieces: Vec<Piece<'a>>,
    pairs: &'a [(String, String)],
    mode: EncodedMode,
) -> Vec<Piece<'a>> {
    if !pieces
        .iter()
        .any(|p| matches!(p, Piece::Raw(s) if s.contains('\n') || s.contains('\r')))
    {
        return pieces;
    }
    let pred: fn(u8) -> bool = match mode {
        EncodedMode::Hex => is_hex_byte,
        EncodedMode::Base64Std => is_b64_std_byte,
        EncodedMode::Base64Url => is_b64_url_byte,
    };
    let min_total = match mode {
        EncodedMode::Hex => 16,
        EncodedMode::Base64Std | EncodedMode::Base64Url => 12,
    };
    let mut next = Vec::with_capacity(pieces.len());
    for piece in pieces {
        match piece {
            Piece::Raw(s) if s.contains('\n') || s.contains('\r') => {
                let mut lines: Vec<(usize, &str)> = Vec::new();
                let mut offset = 0;
                for raw_line in s.split_inclusive('\n') {
                    let line_no_nl = raw_line.strip_suffix('\n').unwrap_or(raw_line);
                    lines.push((offset, line_no_nl));
                    offset += raw_line.len();
                }
                let mut accepted: Vec<(usize, usize, &'a str)> = Vec::new();
                let mut i = 0;
                while i + 1 < lines.len() {
                    let (line0_off, line0) = lines[i];
                    let Some((tok0_s, tok0_e)) = line_token_span(line0, pred, true) else {
                        i += 1;
                        continue;
                    };
                    if tok0_e - tok0_s < 4 {
                        i += 1;
                        continue;
                    }
                    let mut segments: Vec<(usize, usize, &str)> = vec![(
                        line0_off + tok0_s,
                        line0_off + tok0_e,
                        &line0[tok0_s..tok0_e],
                    )];
                    let mut j = i + 1;
                    while j < lines.len() && segments.len() < 128 {
                        let (lj_off, lj) = lines[j];
                        let Some((ts, te)) = line_token_span(lj, pred, false) else {
                            break;
                        };
                        if te - ts < 2 {
                            break;
                        }
                        segments.push((lj_off + ts, lj_off + te, &lj[ts..te]));
                        let rest = lj[te..].trim_matches([' ', '\t', '\r', '\\']);
                        if !rest.is_empty() {
                            break;
                        }
                        j += 1;
                    }
                    if segments.len() < 2 {
                        i += 1;
                        continue;
                    }
                    let mut found = None;
                    let mut end_idx = segments.len();
                    while end_idx >= 2 {
                        let joined: String =
                            segments[..end_idx].iter().map(|(_, _, seg)| *seg).collect();
                        if joined.len() >= min_total {
                            if let Some(label) =
                                try_decode_and_classify(pairs, &joined, mode, false)
                            {
                                found =
                                    Some((segments[0].0, segments[end_idx - 1].1, label, end_idx));
                                break;
                            }
                        }
                        if segments.len() - end_idx >= 2 {
                            break;
                        }
                        end_idx -= 1;
                    }
                    if let Some((span_s, span_e, label, consumed)) = found {
                        accepted.push((span_s, span_e, label));
                        i += consumed;
                    } else {
                        i += 1;
                    }
                }
                if accepted.is_empty() {
                    next.push(Piece::Raw(s));
                } else {
                    apply_spans(s, accepted, &mut next);
                }
            }
            other => next.push(other),
        }
    }
    next
}

const EXPLICIT_SECRET_KEYS: &[&str] = &[
    "api_key",
    "api_secret",
    "secret_key",
    "secret_access_key",
    "access_token",
    "auth_token",
    "private_key",
    "client_secret",
    "refresh_token",
    "password",
    "bearer_token",
];

fn normalize_key_name(key: &str) -> String {
    let bytes = key.as_bytes();
    let mut out = String::with_capacity(bytes.len() + 4);
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'_' || b == b'-' || b == b'.' {
            if !out.is_empty() && !out.ends_with('_') {
                out.push('_');
            }
        } else if b.is_ascii_uppercase() {
            if i > 0 {
                let prev = bytes[i - 1];
                let next_is_lower = bytes.get(i + 1).is_some_and(u8::is_ascii_lowercase);
                if (prev.is_ascii_lowercase() || (prev.is_ascii_uppercase() && next_is_lower))
                    && !out.ends_with('_')
                {
                    out.push('_');
                }
            }
            out.push(b.to_ascii_lowercase() as char);
        } else {
            out.push(b.to_ascii_lowercase() as char);
        }
    }
    out
}

fn is_secret_assignment_key(key: &str) -> bool {
    let norm = normalize_key_name(key.trim());
    EXPLICIT_SECRET_KEYS.iter().any(|&target| {
        norm == target
            || (norm.len() > target.len()
                && norm.ends_with(target)
                && norm.as_bytes()[norm.len() - target.len() - 1] == b'_')
    })
}

fn is_uuid(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (i, &b) in bytes.iter().enumerate() {
        if matches!(i, 8 | 13 | 18 | 23) {
            if b != b'-' {
                return false;
            }
        } else if !b.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

fn is_file_path_like(s: &str) -> bool {
    if s.starts_with('/')
        || s.starts_with("./")
        || s.starts_with("../")
        || s.starts_with("~/")
        || s.starts_with("\\\\")
    {
        return true;
    }
    let bytes = s.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        return true;
    }
    if s.contains('/') && !s.contains('+') {
        let lower = s.to_ascii_lowercase();
        const EXTS: &[&str] = &[
            ".pem", ".key", ".crt", ".pub", ".p12", ".json", ".toml", ".yaml", ".yml", ".env",
            ".txt", ".cfg", ".conf", ".ini", ".log", ".md", ".rs", ".ts", ".js", ".py", ".sh",
            ".go",
        ];
        if EXTS.iter().any(|ext| lower.ends_with(ext)) {
            return true;
        }
        let segments: Vec<&str> = s.split('/').collect();
        if segments.len() >= 3
            && segments.iter().all(|seg| {
                !seg.is_empty()
                    && seg.bytes().all(|b| {
                        b.is_ascii_lowercase()
                            || b.is_ascii_digit()
                            || b == b'_'
                            || b == b'-'
                            || b == b'.'
                    })
            })
        {
            return true;
        }
    }
    false
}

fn is_placeholder_value(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    const SUBSTR_MARKERS: &[&str] = &[
        "placeholder",
        "changeme",
        "change_me",
        "change-me",
        "replaceme",
        "replace_me",
        "replace-me",
        "redacted",
        "your_api_key",
        "your-api-key",
        "yourapikey",
        "your_secret",
        "your-secret",
        "your_token",
        "your-token",
        "your_password",
        "your-password",
        "example_token",
        "example-token",
        "exampletoken",
        "example_key",
        "example-key",
        "example_secret",
        "example-secret",
        "dummy_secret",
        "dummy-secret",
        "dummy_token",
        "dummy-token",
        "dummy_key",
        "fake_secret",
        "fake_token",
        "fake_key",
        "test_token",
        "test-token",
        "test_secret",
        "test-secret",
        "test_api_key",
        "sample_key",
        "sample_token",
        "sample_secret",
        "not_a_secret",
        "insert_here",
        "secret_here",
        "token_here",
        "key_here",
        "password_here",
    ];
    if SUBSTR_MARKERS.iter().any(|m| lower.contains(m)) {
        return true;
    }
    const SEGMENT_WORDS: &[&str] = &[
        "example",
        "sample",
        "placeholder",
        "dummy",
        "fake",
        "mock",
        "changeme",
        "redacted",
        "todo",
        "fixme",
        "your",
        "yours",
        "here",
        "test",
        "testing",
        "default",
        "invalid",
        "unset",
        "notset",
        "none",
        "null",
        "undefined",
        "empty",
        "blank",
        "foobar",
        "localhost",
        "xxx",
        "xxxx",
        "xxxxx",
    ];
    let has_delim = lower.bytes().any(|b| b == b'_' || b == b'-' || b == b'.');
    if has_delim {
        if lower
            .split(['_', '-', '.'])
            .any(|seg| SEGMENT_WORDS.contains(&seg))
        {
            return true;
        }
    } else if SEGMENT_WORDS.contains(&lower.as_str()) {
        return true;
    }
    let bytes = lower.as_bytes();
    let mut run = 1usize;
    for w in bytes.windows(2) {
        if w[0] == w[1] {
            run += 1;
            if run >= 6 {
                return true;
            }
        } else {
            run = 1;
        }
    }
    false
}

fn shannon_entropy(s: &str) -> f64 {
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return 0.0;
    }
    let mut counts = [0u32; 256];
    for &b in bytes {
        counts[b as usize] += 1;
    }
    let len = bytes.len() as f64;
    let mut entropy = 0.0;
    for &c in &counts {
        if c > 0 {
            let p = c as f64 / len;
            entropy -= p * p.log2();
        }
    }
    entropy
}

fn is_high_entropy_opaque_secret(val: &str) -> bool {
    if val.len() < MIN_OPAQUE_SECRET_BYTES || val.len() > MAX_OPAQUE_SECRET_BYTES {
        return false;
    }
    if !val.bytes().all(|b| b.is_ascii_graphic()) {
        return false;
    }
    if val.starts_with('$')
        || val.starts_with('<')
        || val.starts_with('{')
        || val.starts_with('%')
        || val.contains("${")
        || val.contains("{{")
        || val.contains("}}")
        || val.contains("://")
        || val.contains("::")
        || val.contains("->")
        || val.contains("[redacted")
    {
        return false;
    }
    if is_uuid(val) || is_file_path_like(val) || is_placeholder_value(val) {
        return false;
    }
    if val.contains('.')
        && val.split('.').all(|seg| {
            !seg.is_empty()
                && seg
                    .bytes()
                    .all(|b| b.is_ascii_alphabetic() || b == b'_' || b == b'-')
        })
    {
        return false;
    }

    let is_lower_hex = val
        .bytes()
        .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'));
    let is_upper_hex = val
        .bytes()
        .all(|b| b.is_ascii_digit() || matches!(b, b'A'..=b'F'));
    if is_lower_hex || is_upper_hex {
        let n_digits = val.bytes().filter(u8::is_ascii_digit).count();
        let n_alpha = val.len() - n_digits;
        return n_digits >= 3 && n_alpha >= 3 && shannon_entropy(val) >= 3.2;
    }

    let mut n_lower = 0usize;
    let mut n_upper = 0usize;
    let mut n_digit = 0usize;
    let mut n_special = 0usize;
    let mut n_b64_special = 0usize;
    for b in val.bytes() {
        if b.is_ascii_lowercase() {
            n_lower += 1;
        } else if b.is_ascii_uppercase() {
            n_upper += 1;
        } else if b.is_ascii_digit() {
            n_digit += 1;
        } else {
            n_special += 1;
            if matches!(b, b'+' | b'/' | b'=') {
                n_b64_special += 1;
            }
        }
    }

    let ident_chars_only = val
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if ident_chars_only {
        if (n_upper == 0 || n_lower == 0) && n_digit < 3 {
            return false;
        }
        if n_digit <= 1 && n_b64_special == 0 && n_lower * 2 > val.len() {
            return false;
        }
    }

    let classes = usize::from(n_lower > 0)
        + usize::from(n_upper > 0)
        + usize::from(n_digit > 0)
        + usize::from(n_special > 0);
    if classes < 2 {
        return false;
    }

    let entropy = shannon_entropy(val);
    if classes == 2 {
        if n_digit >= 3 && (n_lower > 0 || n_upper > 0) {
            return entropy >= 3.4;
        }
        if n_upper >= 6 && n_lower >= 6 && n_special == 0 {
            return entropy >= 3.9 && n_lower * 2 <= val.len();
        }
        return false;
    }

    if n_digit == 0 && n_b64_special == 0 && n_special <= 3 && n_lower * 2 > val.len() {
        return false;
    }
    entropy >= 3.5
}

fn replace_bearer_headers<'a>(pieces: Vec<Piece<'a>>, re: &Regex) -> Vec<Piece<'a>> {
    let mut next = Vec::with_capacity(pieces.len());
    for piece in pieces {
        match piece {
            Piece::Raw(s) => {
                let mut cursor = 0;
                for caps in re.captures_iter(s) {
                    if let Some(m) = caps.get(2) {
                        if is_placeholder_value(m.as_str()) {
                            continue;
                        }
                        if m.start() > cursor {
                            next.push(Piece::Raw(&s[cursor..m.start()]));
                        }
                        next.push(Piece::Redacted("bearer token"));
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

fn replace_secret_assignments<'a>(pieces: Vec<Piece<'a>>, re: &Regex) -> Vec<Piece<'a>> {
    let mut next = Vec::with_capacity(pieces.len());
    for piece in pieces {
        match piece {
            Piece::Raw(s) => {
                let bytes = s.as_bytes();
                let mut cursor = 0;
                for caps in re.captures_iter(s) {
                    let Some(key_m) = caps.get(1).or_else(|| caps.get(2)).or_else(|| caps.get(3))
                    else {
                        continue;
                    };
                    let Some(sep_m) = caps.get(4) else {
                        continue;
                    };
                    if !is_secret_assignment_key(key_m.as_str()) {
                        continue;
                    }
                    let sep = sep_m.as_str();
                    if sep == "=" {
                        let prev_bad = sep_m.start() > 0
                            && matches!(bytes[sep_m.start() - 1], b'=' | b'!' | b'<' | b'>');
                        let next_bad =
                            sep_m.end() < bytes.len() && matches!(bytes[sep_m.end()], b'=' | b'>');
                        if prev_bad || next_bad {
                            continue;
                        }
                    } else if sep == ":" {
                        let prev_bad = sep_m.start() > 0 && bytes[sep_m.start() - 1] == b':';
                        let next_bad = sep_m.end() < bytes.len() && bytes[sep_m.end()] == b':';
                        if prev_bad || next_bad {
                            continue;
                        }
                    }

                    let (val_m, expected_quote) = if let Some(m) = caps.get(5) {
                        (m, Some(b'"'))
                    } else if let Some(m) = caps.get(6) {
                        (m, Some(b'\''))
                    } else if let Some(m) = caps.get(7) {
                        (m, None)
                    } else {
                        continue;
                    };

                    if let Some(q) = expected_quote {
                        let end_ok = val_m.end() == bytes.len()
                            || bytes[val_m.end()] == q
                            || bytes[val_m.end()] == b'\n'
                            || bytes[val_m.end()] == b'\r';
                        if !end_ok {
                            continue;
                        }
                    } else if val_m.end() < bytes.len() && matches!(bytes[val_m.end()], b'(' | b'[')
                    {
                        continue;
                    }

                    if !is_high_entropy_opaque_secret(val_m.as_str()) {
                        continue;
                    }
                    if val_m.start() < cursor {
                        continue;
                    }
                    if val_m.start() > cursor {
                        next.push(Piece::Raw(&s[cursor..val_m.start()]));
                    }
                    next.push(Piece::Redacted("secret"));
                    cursor = val_m.end();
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
        let encoded_pairs = precompute_encoded_pairs(&filtered);
        Redactor {
            pairs: filtered,
            encoded_pairs,
        }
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
                images,
            } => Message::ToolResult {
                id: id.clone(),
                name: name.clone(),
                content: self.apply(content),
                is_error: *is_error,
                images: images.clone(),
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

    fn redact_json_string_for_key(&self, key: &str, value: &str) -> String {
        let redacted = self.apply(value);
        if redacted == value
            && is_secret_assignment_key(key)
            && is_high_entropy_opaque_secret(value)
        {
            "[redacted secret]".to_string()
        } else {
            redacted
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
                for (k, v) in map.iter_mut() {
                    if let serde_json::Value::String(s) = v {
                        *s = self.redact_json_string_for_key(k, s);
                    } else {
                        self.redact_json_in_place(v);
                    }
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
                    .map(|(k, v)| {
                        let next_v = if let serde_json::Value::String(s) = v {
                            serde_json::Value::String(self.redact_json_string_for_key(k, s))
                        } else {
                            self.redact_json(v)
                        };
                        (k.clone(), next_v)
                    })
                    .collect(),
            ),
            other => other.clone(),
        }
    }

    pub fn apply(&self, text: &str) -> String {
        if text.is_empty() {
            return String::new();
        }
        let p = patterns();
        let mut pieces = vec![Piece::Raw(text)];
        pieces = replace_literals(pieces, &self.pairs);
        pieces = replace_line_split_literals(pieces, &self.pairs);
        pieces = split_preserved_markers(pieces, &p.redacted_marker);
        if !self.pairs.is_empty() {
            pieces =
                replace_encoded_blobs(pieces, &self.pairs, &p.hex_blob, 1, EncodedMode::Hex, true);
            pieces = replace_encoded_blobs(
                pieces,
                &self.pairs,
                &p.b64_url_blob,
                0,
                EncodedMode::Base64Url,
                true,
            );
            pieces = replace_encoded_blobs(
                pieces,
                &self.pairs,
                &p.b64_std_blob,
                0,
                EncodedMode::Base64Std,
                true,
            );
        }
        pieces = replace_literals(pieces, &self.encoded_pairs);
        pieces = replace_line_split_literals(pieces, &self.encoded_pairs);
        pieces = replace_whole_matches(pieces, &p.pem_private_key, "private key", false);
        pieces =
            replace_line_split_pattern(pieces, &p.github_token_unbounded, "github token", false);
        pieces = replace_line_split_pattern(pieces, &p.aws_access_key_unbounded, "aws key", false);
        pieces = replace_line_split_pattern(pieces, &p.api_key, "api key", true);
        pieces = replace_whole_matches(pieces, &p.github_token, "github token", false);
        pieces = replace_whole_matches(pieces, &p.aws_access_key, "aws key", false);
        pieces = replace_whole_matches(pieces, &p.api_key, "api key", true);
        pieces = replace_capture_group(pieces, &p.url_password, 2, "password");
        pieces = replace_bearer_headers(pieces, &p.bearer_header);
        pieces = replace_multiline_encoded_blobs(pieces, &self.pairs, EncodedMode::Hex);
        pieces = replace_multiline_encoded_blobs(pieces, &self.pairs, EncodedMode::Base64Url);
        pieces = replace_multiline_encoded_blobs(pieces, &self.pairs, EncodedMode::Base64Std);
        pieces =
            replace_encoded_blobs(pieces, &self.pairs, &p.hex_blob, 1, EncodedMode::Hex, false);
        pieces = replace_encoded_blobs(
            pieces,
            &self.pairs,
            &p.b64_url_blob,
            0,
            EncodedMode::Base64Url,
            false,
        );
        pieces = replace_encoded_blobs(
            pieces,
            &self.pairs,
            &p.b64_std_blob,
            0,
            EncodedMode::Base64Std,
            false,
        );
        pieces = replace_secret_assignments(pieces, &p.secret_assignment);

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

        for (_, val) in self
            .redactor
            .pairs
            .iter()
            .chain(self.redactor.encoded_pairs.iter())
        {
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

        if redacted.contains('\n') || redacted.contains('\r') || redacted.ends_with('\\') {
            let max_len = self
                .redactor
                .pairs
                .iter()
                .chain(self.redactor.encoded_pairs.iter())
                .map(|(_, v)| v.len())
                .max()
                .unwrap_or(64)
                .max(64);
            let mut tail_start = redacted.len().saturating_sub(max_len * 2 + 64);
            while tail_start > 0 && !redacted.is_char_boundary(tail_start) {
                tail_start -= 1;
            }
            let mut tail_end = redacted.len();
            let tbytes = redacted.as_bytes();
            let mut probe = tail_end;
            while probe > tail_start && (tbytes[probe - 1] == b' ' || tbytes[probe - 1] == b'\t') {
                probe -= 1;
            }
            if probe > tail_start && tbytes[probe - 1] == b'\n' {
                probe -= 1;
                if probe > tail_start && tbytes[probe - 1] == b'\r' {
                    probe -= 1;
                }
                if probe > tail_start && tbytes[probe - 1] == b'\\' {
                    probe -= 1;
                }
                tail_end = probe;
            } else if probe > tail_start && tbytes[probe - 1] == b'\\' {
                tail_end = probe - 1;
            }
            let compacted = compact_line_breaks(&redacted[tail_start..tail_end]);
            let cbytes = compacted.text.as_bytes();
            for (_, val) in self
                .redactor
                .pairs
                .iter()
                .chain(self.redactor.encoded_pairs.iter())
            {
                let vbytes = val.as_bytes();
                let max_k = vbytes.len().saturating_sub(1).min(cbytes.len());
                for k in (1..=max_k).rev() {
                    if !val.is_char_boundary(k) {
                        continue;
                    }
                    if cbytes.ends_with(&vbytes[..k]) {
                        let c_start = cbytes.len() - k;
                        let orig_abs = tail_start + compacted.orig_pos[c_start];
                        safe_end = safe_end.min(orig_abs);
                        break;
                    }
                }
            }
            let c_key_start = cbytes
                .iter()
                .rposition(|&b| !is_key_token_char(b))
                .map_or(0, |i| i + 1);
            let c_key_tok = &compacted.text[c_key_start..];
            if KEY_SECRET_PREFIXES.iter().any(|p| c_key_tok.starts_with(p)) {
                let orig_abs = tail_start + compacted.orig_pos[c_key_start];
                safe_end = safe_end.min(orig_abs);
            }
            let c_word_start = cbytes
                .iter()
                .rposition(|&b| !is_word_char(b))
                .map_or(0, |i| i + 1);
            let c_word_tok = &compacted.text[c_word_start..];
            if WORD_SECRET_PREFIXES
                .iter()
                .any(|p| c_word_tok.starts_with(p))
            {
                let orig_abs = tail_start + compacted.orig_pos[c_word_start];
                safe_end = safe_end.min(orig_abs);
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

        if let Some(sep_rel) = line_tail.rfind(['=', ':']) {
            let before_sep = line_tail[..sep_rel].trim_end_matches([' ', '\t']);
            let before_sep = before_sep
                .strip_suffix(':')
                .map_or(before_sep, |s| s.trim_end_matches([' ', '\t']));
            let key_trimmed = before_sep.trim_end_matches(['"', '\'']);
            let key_start = key_trimmed
                .as_bytes()
                .iter()
                .rposition(|&b| !(b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')))
                .map_or(0, |i| i + 1);
            let key_candidate = &key_trimmed[key_start..];
            if is_secret_assignment_key(key_candidate) {
                let after_sep = &line_tail[sep_rel + 1..];
                let ws_len = after_sep
                    .bytes()
                    .take_while(|&b| b == b' ' || b == b'\t')
                    .count();
                let mut val_start_in_after = ws_len;
                let quote = after_sep.as_bytes().get(val_start_in_after).copied();
                if matches!(quote, Some(b'"' | b'\'')) {
                    val_start_in_after += 1;
                }
                let val_part = &after_sep[val_start_in_after..];
                let has_delim = if let Some(q @ (b'"' | b'\'')) = quote {
                    val_part.bytes().any(|b| b == q || b.is_ascii_whitespace())
                } else {
                    val_part.bytes().any(|b| {
                        b.is_ascii_whitespace()
                            || matches!(
                                b,
                                b'"' | b'\''
                                    | b','
                                    | b';'
                                    | b')'
                                    | b']'
                                    | b'}'
                                    | b'&'
                                    | b'('
                                    | b'['
                            )
                    })
                };
                let val_abs = line_start + sep_rel + 1 + val_start_in_after;
                if !val_part.is_empty()
                    && !has_delim
                    && !redacted[val_abs..].starts_with("[redacted ")
                {
                    safe_end = safe_end.min(val_abs);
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
