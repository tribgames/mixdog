//! The card header's page title and favicon: a title that only restates the page URL is dropped, and a favicon is kept only
//! as a bounded image data URL.

use mixdog_browser_policy::redaction::redact_browser_text;

const PAGE_TITLE_MAX_CHARS: usize = 200;
pub(super) const FAVICON_DATA_URL_MAX_CHARS: usize = 16 * 1024;

fn percent_decode_lossy(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| raw.to_owned())
}

use mixdog_js::hex_digit as hex_val;

fn canonical_host_port(raw_host: &str) -> String {
    let trimmed = raw_host.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let worth_url_parse = trimmed.contains(['.', ':', '[', ']']) || !trimmed.is_ascii() || trimmed.eq_ignore_ascii_case("localhost");
    if worth_url_parse
        && let Ok(parsed) = url::Url::parse(&format!("http://{trimmed}"))
        && let Some(host) = parsed.host_str()
    {
        let host_lower = host.to_ascii_lowercase();
        let port = match parsed.port() {
            Some(p) if p != 80 && p != 443 => format!(":{p}"),
            _ => String::new(),
        };
        return format!("{host_lower}{port}");
    }
    let host_lower = trimmed.to_ascii_lowercase();
    host_lower.strip_suffix(":80").or_else(|| host_lower.strip_suffix(":443")).unwrap_or(&host_lower).to_owned()
}

fn strip_scheme_and_auth(raw: &str) -> &str {
    let trimmed = raw.trim();
    let without_scheme = match trimmed.find("://") {
        Some(idx) if idx > 0 && trimmed[..idx].bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.')) => &trimmed[idx + 3..],
        _ => trimmed,
    };
    let auth_end = without_scheme.find(['/', '?', '#']).unwrap_or(without_scheme.len());
    match without_scheme[..auth_end].find('@') {
        Some(at) => &without_scheme[at + 1..],
        None => without_scheme,
    }
}

struct NormalizedUrlParts {
    host: String,
    head: String,
    full: String,
}

fn normalize_url_parts(raw: &str) -> NormalizedUrlParts {
    let without_scheme = strip_scheme_and_auth(raw);
    let (head_part, rest_part) = match without_scheme.find(['?', '#']) {
        Some(idx) => (&without_scheme[..idx], &without_scheme[idx..]),
        None => (without_scheme, ""),
    };
    let (raw_host, raw_path) = match head_part.find('/') {
        Some(slash) => (&head_part[..slash], &head_part[slash..]),
        None => (head_part, ""),
    };
    let host = canonical_host_port(raw_host);
    let decoded_path = percent_decode_lossy(raw_path);
    let trimmed_path = decoded_path.trim_end_matches('/');
    let head = format!("{host}{trimmed_path}");
    let full = if rest_part.is_empty() { head.clone() } else { format!("{host}{decoded_path}{}", percent_decode_lossy(rest_part)) };
    NormalizedUrlParts { host, head, full }
}

fn split_truncation(raw: &str) -> Option<(&str, &str)> {
    if let Some(idx) = raw.find('…') {
        return Some((&raw[..idx], &raw[idx + '…'.len_utf8()..]));
    }
    if let Some(idx) = raw.find("...") {
        return Some((&raw[..idx], &raw[idx + 3..]));
    }
    None
}

fn strip_incomplete_percent(value: &str) -> &str {
    let bytes = value.as_bytes();
    if bytes.last() == Some(&b'%') {
        return &value[..value.len() - 1];
    }
    if bytes.len() >= 2 && bytes[bytes.len() - 2] == b'%' && bytes[bytes.len() - 1].is_ascii_hexdigit() {
        return &value[..value.len() - 2];
    }
    value
}

fn looks_like_truncated_url(trimmed: &str, left: &str, right: &str) -> bool {
    if trimmed.chars().any(char::is_whitespace) {
        return false;
    }
    if let Some(idx) = left.find("://")
        && idx > 0
        && left[..idx].bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
        && !left[idx + 3..].is_empty()
    {
        return true;
    }
    let no_auth = strip_scheme_and_auth(left);
    let Some(sep) = no_auth.find(['/', '?', '#']) else {
        return false;
    };
    if sep == 0 {
        return false;
    }
    let raw_host = &no_auth[..sep];
    let host_looks_real = raw_host.contains('.') || raw_host.contains(':') || raw_host.eq_ignore_ascii_case("localhost") || raw_host.starts_with('[');
    if !host_looks_real {
        return false;
    }
    left.contains(['?', '&', '#', '=']) || right.contains(['?', '&', '#', '=']) || trimmed.chars().count() >= 64
}

fn title_is_page_url(title: &str, page_url: &str) -> bool {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return false;
    }
    fn strip_www(s: &str) -> &str {
        s.strip_prefix("www.").unwrap_or(s)
    }
    let url_parts = (!page_url.trim().is_empty()).then(|| normalize_url_parts(page_url));
    if let Some(ref url_parts) = url_parts
        && !url_parts.head.is_empty()
    {
        let title_parts = normalize_url_parts(trimmed);
        if !title_parts.head.is_empty() && (title_parts.head == url_parts.head || strip_www(&title_parts.head) == strip_www(&url_parts.head)) {
            return true;
        }
    }
    if let Some((left, right)) = split_truncation(trimmed) {
        let left_clean = strip_incomplete_percent(left);
        if !left_clean.is_empty()
            && let Some(ref url_parts) = url_parts
            && !url_parts.head.is_empty()
        {
            let left_parts = normalize_url_parts(left_clean);
            let has_query_or_hash = left_clean.contains(['?', '#']);
            let long_enough = left_parts.full.len() >= 8 || (!left_parts.host.is_empty() && strip_www(&left_parts.host) == strip_www(&url_parts.host));
            let prefix_matches = long_enough
                && (url_parts.full.starts_with(&left_parts.full)
                    || strip_www(&url_parts.full).starts_with(strip_www(&left_parts.full))
                    || (!has_query_or_hash
                        && (url_parts.head.starts_with(&left_parts.head) || strip_www(&url_parts.head).starts_with(strip_www(&left_parts.head)))));
            if prefix_matches {
                if right.is_empty() || !trimmed.chars().any(char::is_whitespace) {
                    return true;
                }
                if url_parts.full.ends_with(&percent_decode_lossy(right)) {
                    return true;
                }
            }
        }
        if looks_like_truncated_url(trimmed, left, right) {
            return true;
        }
    }
    false
}

pub fn clean_page_title(raw: &str, page_url: &str) -> Option<String> {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() || title_is_page_url(&collapsed, page_url) {
        return None;
    }
    let redacted = redact_browser_text(&collapsed);
    let trimmed = redacted.trim();
    if trimmed.is_empty() || title_is_page_url(trimmed, page_url) {
        return None;
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= PAGE_TITLE_MAX_CHARS {
        Some(trimmed.to_owned())
    } else {
        let mut s: String = chars[..PAGE_TITLE_MAX_CHARS - 1].iter().collect();
        s.push('…');
        Some(s)
    }
}

pub fn safe_data_image_url(raw: &str, max_chars: usize) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > max_chars {
        return None;
    }
    let rest = trimmed.strip_prefix("data:image/")?;
    let (mime, payload) = rest.split_once(";base64,")?;
    let mime_lower = mime.to_ascii_lowercase();
    if !matches!(mime_lower.as_str(), "png" | "jpeg" | "jpg" | "webp" | "gif" | "svg+xml" | "x-icon" | "vnd.microsoft.icon") {
        return None;
    }
    if payload.is_empty() || !payload.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=' | b'\n' | b'\r' | b' ')) {
        return None;
    }
    Some(trimmed.to_owned())
}
