//! Defense-in-depth input validation, URL sanitization, secret scrubbing, and payload bounding for
//! host-managed browser operations (`BCU-08`, `m-4533`, `eval-bcu-04b`).
//!
//! All text returning from browser engines, diagnostics, and errors passes through these functions
//! so passwords, OTPs, cookies, bearer tokens, sensitive query parameters, fragments, raw vendor
//! flags, and CDP/WS endpoints never cross into board replies, errors, logs, or recovery manifests.
//!
//! For `BrowserTarget::Authenticated`, enforces the strict structural boundary from `eval-bcu-04b`
//! §4: URLs stripped strictly to `origin + pathname`, `console_errors` always cleared,
//! `failed_requests` reduced to `<status> <METHOD> <origin><pathname>`, and all metadata scrubbed
//! of query/fragment strings and OTP-like digit sequences.

use std::path::Path;

use cf_proto::capabilities::{MAX_BROWSER_ELEMENT_REF_BYTES, MAX_BROWSER_FILL_FIELDS};
use cf_proto::{
    BrowserAction, BrowserActionResult, BrowserDiagnosticResult, BrowserFailureDiagnostics, BrowserFillFieldResult,
    BrowserTarget,
};

/// Maximum UTF-8 byte size for a single browser observation string.
pub const MAX_OBSERVATION_BYTES: usize = 16 * 1024;
/// Maximum UTF-8 byte size for page titles or URLs in results.
pub const MAX_META_FIELD_BYTES: usize = 512;
/// Maximum UTF-8 byte size for authenticated page titles.
pub const MAX_AUTH_TITLE_BYTES: usize = 128;
/// Maximum UTF-8 byte size for individual failure/issue items.
pub const MAX_ITEM_BYTES: usize = 256;
/// Maximum number of items kept in each structured failure vector.
pub const MAX_FAILURE_ITEMS: usize = 16;
/// Maximum number of tab references reported in `open_tabs`.
pub const MAX_OPEN_TABS: usize = 32;
/// Maximum UTF-8 byte size for diagnostic summary text.
pub const MAX_DIAG_SUMMARY_BYTES: usize = 2048;
/// Maximum number of diagnostic issues reported.
pub const MAX_DIAG_ISSUES: usize = 24;
/// Maximum UTF-8 byte size for sanitized error strings.
pub const MAX_ERROR_BYTES: usize = 512;
/// Maximum accepted URL length from callers.
pub const MAX_URL_BYTES: usize = 4096;
/// Maximum accepted URL length for agent-requested login handovers (`m-5611`).
pub const MAX_LOGIN_URL_BYTES: usize = 2048;
/// Maximum UTF-8 character count for sanitized login request reasons (`m-5611`).
pub const MAX_LOGIN_REASON_CHARS: usize = 200;

/// Sensitive URL query parameter keys whose values are always redacted in outputs.
const SENSITIVE_QUERY_KEYS: &[&str] = &[
    "token",
    "access_token",
    "refresh_token",
    "id_token",
    "auth",
    "authorization",
    "password",
    "passwd",
    "pass",
    "pwd",
    "secret",
    "client_secret",
    "key",
    "api_key",
    "apikey",
    "session",
    "session_id",
    "sessionid",
    "sid",
    "cookie",
    "jwt",
    "bearer",
    "otp",
    "totp",
    "code",
    "pin",
    "sig",
    "signature",
];

/// Validates that a caller-supplied URL uses strictly `http://` or `https://` with a non-empty host
/// and no control characters or embedded whitespace.
pub fn validate_http_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("URL must not be empty".to_owned());
    }
    if trimmed.len() > MAX_URL_BYTES {
        return Err(format!("URL exceeds maximum length of {MAX_URL_BYTES} bytes"));
    }
    if trimmed.bytes().any(|b| b < 0x21 || b == 0x7f) {
        return Err("URL must not contain whitespace or control characters".to_owned());
    }
    let lower = trimmed.to_ascii_lowercase();
    let rest = if let Some(after) = lower.strip_prefix("http://") {
        after
    } else if let Some(after) = lower.strip_prefix("https://") {
        after
    } else {
        let scheme = trimmed.split(':').next().unwrap_or("unknown");
        return Err(format!("unsupported URL scheme {scheme:?}: only http:// and https:// URLs are allowed"));
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host_part = authority.rsplit('@').next().unwrap_or("");
    if host_part.is_empty() || host_part == ":" || host_part.starts_with(':') {
        return Err("URL must include a non-empty host".to_owned());
    }
    Ok(trimmed.to_owned())
}

/// Strictly validates a caller-supplied login handover URL and returns `(valid_url, canonical_origin)`
/// (`m-5611`).
///
/// Enforces:
/// - `http://` or `https://` scheme ONLY (case-insensitive)
/// - Bounded `<= MAX_LOGIN_URL_BYTES` (2048 bytes)
/// - Zero ASCII/Unicode control characters or whitespace
/// - Zero userinfo (`@` in authority strictly refused) and zero backslashes in authority
/// - Valid non-empty host (hostname, IPv4, or bracketed IPv6 literal)
/// - Valid port `1..=65535` if supplied
/// - Canonical lowercase `origin` (`scheme://host[:port]`) dropping default `:80` (`http`) and
///   `:443` (`https`).
pub fn validate_login_request_url(raw: &str) -> Result<(String, String), String> {
    if raw.is_empty() {
        return Err("login URL must not be empty".to_owned());
    }
    if raw.len() > MAX_LOGIN_URL_BYTES {
        return Err(format!("login URL exceeds maximum length of {MAX_LOGIN_URL_BYTES} bytes"));
    }
    if raw.bytes().any(|b| b <= 0x20 || b == 0x7f) || raw.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("login URL must not contain whitespace or control characters".to_owned());
    }

    let bytes = raw.as_bytes();
    let (scheme, default_port, rest) = if bytes.get(..7).is_some_and(|p| p.eq_ignore_ascii_case(b"http://")) {
        ("http", 80u16, &raw[7..])
    } else if bytes.get(..8).is_some_and(|p| p.eq_ignore_ascii_case(b"https://")) {
        ("https", 443u16, &raw[8..])
    } else {
        return Err("unsupported login URL scheme: only http:// and https:// URLs are allowed".to_owned());
    };

    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() {
        return Err("login URL must include a non-empty host".to_owned());
    }
    if authority.contains('@') {
        return Err("login URL must not contain credentials or userinfo".to_owned());
    }
    if authority.contains('\\') {
        return Err("login URL authority must not contain backslashes".to_owned());
    }

    let parse_port = |port_str: &str| -> Result<u16, String> {
        if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
            return Err("login URL port must be a valid integer between 1 and 65535".to_owned());
        }
        let port = port_str
            .parse::<u16>()
            .map_err(|_| "login URL port must be a valid integer between 1 and 65535".to_owned())?;
        if port == 0 {
            return Err("login URL port must be between 1 and 65535".to_owned());
        }
        Ok(port)
    };

    let (canon_host, port_opt) = if let Some(after_open) = authority.strip_prefix('[') {
        let Some(close_idx) = after_open.find(']') else {
            return Err("login URL contains an unterminated IPv6 host literal".to_owned());
        };
        let ipv6_str = &after_open[..close_idx];
        let ipv6: std::net::Ipv6Addr =
            ipv6_str.parse().map_err(|_| "login URL contains an invalid IPv6 host literal".to_owned())?;
        let tail = &after_open[close_idx + 1..];
        let port = if tail.is_empty() {
            None
        } else if let Some(port_str) = tail.strip_prefix(':') {
            Some(parse_port(port_str)?)
        } else {
            return Err("login URL contains unexpected characters after IPv6 host literal".to_owned());
        };
        (format_whatwg_ipv6(ipv6), port)
    } else {
        if authority.contains('[') || authority.contains(']') {
            return Err("login URL host contains invalid brackets".to_owned());
        }
        let (host_raw, port) = match authority.split_once(':') {
            Some((h, p)) => (h, Some(parse_port(p)?)),
            None => (authority, None),
        };
        if host_raw.is_empty() || host_raw.len() > 253 {
            return Err("login URL must include a valid non-empty host".to_owned());
        }
        let canon = canonicalize_non_ipv6_login_host(host_raw)?;
        (canon, port)
    };

    let origin = match port_opt.filter(|&p| p != default_port) {
        Some(port) => format!("{scheme}://{canon_host}:{port}"),
        None => format!("{scheme}://{canon_host}"),
    };
    Ok((raw.to_owned(), origin))
}

fn format_whatwg_ipv6(ipv6: std::net::Ipv6Addr) -> String {
    use std::fmt::Write as _;

    let segs = ipv6.segments();
    let mut best_start = 0usize;
    let mut best_len = 0usize;
    let mut cur_start = 0usize;
    let mut cur_len = 0usize;
    for (i, &seg) in segs.iter().enumerate() {
        if seg == 0 {
            if cur_len == 0 {
                cur_start = i;
            }
            cur_len += 1;
            if cur_len > best_len {
                best_start = cur_start;
                best_len = cur_len;
            }
        } else {
            cur_len = 0;
        }
    }
    let compress = (best_len > 1).then_some((best_start, best_start + best_len));

    let mut out = String::with_capacity(41);
    out.push('[');
    let mut i = 0;
    while i < 8 {
        if let Some((start, end)) = compress {
            if i == start {
                out.push_str("::");
                i = end;
                continue;
            }
        }
        if i > 0 && !out.ends_with("::") {
            out.push(':');
        }
        let _ = write!(out, "{:x}", segs[i]);
        i += 1;
    }
    out.push(']');
    out
}

fn is_whatwg_numeric_label(label: &str) -> bool {
    if label.is_empty() {
        return false;
    }
    if label.bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }
    if let Some(hex) = label.strip_prefix("0x").or_else(|| label.strip_prefix("0X")) {
        return hex.bytes().all(|b| b.is_ascii_hexdigit());
    }
    false
}

fn canonicalize_non_ipv6_login_host(host: &str) -> Result<String, String> {
    if host.starts_with('.') || host.ends_with('.') {
        return Err("login URL hostname must not start or end with a dot".to_owned());
    }
    let mut label_count = 0usize;
    let mut last_label = "";
    let mut all_strict_decimal_octets = true;
    for label in host.split('.') {
        if label.is_empty() || label.len() > 63 {
            return Err("login URL hostname contains an empty or overlong label".to_owned());
        }
        if label.starts_with('-') || label.ends_with('-') {
            return Err("login URL hostname label must not start or end with '-'".to_owned());
        }
        if !label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return Err("login URL hostname contains invalid characters".to_owned());
        }
        if !label.bytes().all(|b| b.is_ascii_digit()) || (label.len() > 1 && label.starts_with('0')) {
            all_strict_decimal_octets = false;
        }
        label_count += 1;
        last_label = label;
    }
    if is_whatwg_numeric_label(last_label) {
        if label_count == 4 && all_strict_decimal_octets {
            if let Ok(ipv4) = host.parse::<std::net::Ipv4Addr>() {
                return Ok(ipv4.to_string());
            }
        }
        return Err("login URL host is neither a valid IPv4 address nor a valid hostname".to_owned());
    }
    Ok(host.to_ascii_lowercase())
}

/// Sanitizes an agent-supplied login request reason into bounded single-line plain text
/// (`<= MAX_LOGIN_REASON_CHARS` UTF-8 characters), stripping control characters, collapsing
/// newlines/whitespace, and rejecting empty reasons (`m-5611`).
pub fn sanitize_login_reason(raw: &str) -> Result<String, String> {
    let mut cleaned = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_whitespace() {
            cleaned.push(' ');
        } else if !ch.is_control() {
            cleaned.push(ch);
        }
    }
    let collapsed: String = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return Err("login request reason must not be empty".to_owned());
    }
    if collapsed.chars().count() <= MAX_LOGIN_REASON_CHARS {
        return Ok(collapsed);
    }
    let mut capped: String = collapsed.chars().take(MAX_LOGIN_REASON_CHARS.saturating_sub(3)).collect();
    while capped.ends_with(' ') {
        capped.pop();
    }
    capped.push_str("...");
    Ok(capped)
}

/// Truncates `text` to at most `max_bytes` on a valid UTF-8 character boundary.
pub fn truncate_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = text[..end].to_owned();
    if max_bytes >= 3 {
        let suffix = "...";
        while out.len() + suffix.len() > max_bytes {
            out.pop();
        }
        out.push_str(suffix);
    }
    out
}

const SENSITIVE_PATH_MARKERS: &[&str] =
    &["otp", "code", "token", "auth", "verify", "callback", "session", "magic", "reset"];

fn percent_decode_segment(seg: &str) -> Option<String> {
    let bytes = seg.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = (bytes[i + 1] as char).to_digit(16)?;
            let lo = (bytes[i + 2] as char).to_digit(16)?;
            decoded.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            decoded.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(decoded).ok()
}

fn is_sensitive_path_token(decoded: &str) -> bool {
    if decoded.is_empty() {
        return false;
    }
    // Any non-ASCII or ASCII control character in an authenticated path segment -> redact.
    if decoded.bytes().any(|b| !(0x20..=0x7e).contains(&b)) {
        return true;
    }
    // Any segment containing 4+ consecutive ASCII digits (e.g. OTP / PIN / confirmation code).
    let mut digit_run = 0usize;
    for b in decoded.bytes() {
        if b.is_ascii_digit() {
            digit_run += 1;
            if digit_run >= 4 {
                return true;
            }
        } else {
            digit_run = 0;
        }
    }
    // Long hex / base64 / opaque token segments (>= 16 token chars).
    if decoded.len() >= 16 {
        if decoded.bytes().all(|b| b.is_ascii_hexdigit()) {
            return true;
        }
        let all_token_chars = decoded
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'~' | b'+' | b'/' | b'=' | b'-'));
        if all_token_chars {
            let has_digit = decoded.bytes().any(|b| b.is_ascii_digit());
            let has_upper = decoded.bytes().any(|b| b.is_ascii_uppercase());
            let has_lower = decoded.bytes().any(|b| b.is_ascii_lowercase());
            let has_opaque_punct = decoded.bytes().any(|b| matches!(b, b'+' | b'/' | b'='));
            let long_alnum = decoded.len() >= 24 && decoded.bytes().all(|b| b.is_ascii_alphanumeric());
            if has_digit || has_opaque_punct || (has_upper && has_lower) || long_alnum {
                return true;
            }
        }
    }
    false
}

/// Scrubs sensitive URL path segments for authenticated mode: percent-decodes each segment first
/// (failing closed to `[redacted]` on malformed escapes or non-ASCII/control characters), replaces
/// any segment containing 4+ consecutive digits or long hex/base64/opaque tokens (>= 16 chars),
/// and redacts segments following (even chained!) sensitive path markers (`otp`, `code`, `token`,
/// `auth`, `verify`, `callback`, `session`, `magic`, `reset`).
pub fn scrub_authenticated_pathname(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    let mut redact_next = false;
    for (idx, seg) in path.split('/').enumerate() {
        if idx > 0 {
            out.push('/');
        }
        if seg.is_empty() {
            continue;
        }
        let Some(decoded) = percent_decode_segment(seg) else {
            out.push_str("[redacted]");
            redact_next = false;
            continue;
        };
        let lower = decoded.to_ascii_lowercase();
        if SENSITIVE_PATH_MARKERS.iter().any(|m| *m == lower) {
            out.push_str(&decoded);
            // Keep `redact_next = true` across chained markers (e.g. `/auth/callback/<secret>`).
            redact_next = true;
            continue;
        }
        if redact_next {
            out.push_str("[redacted]");
            redact_next = false;
            continue;
        }
        if is_sensitive_path_token(&decoded) {
            out.push_str("[redacted]");
        } else {
            out.push_str(seg);
        }
    }
    if out.is_empty() {
        "/".to_owned()
    } else {
        out
    }
}

/// Strictly reduces an `http://` or `https://` URL to `origin + pathname` ONLY (dropping userinfo,
/// query strings, and fragments). Returns `None` for non-`http(s)` or malformed URLs.
pub fn strict_origin_pathname(raw: &str) -> Option<String> {
    strict_origin_pathname_inner(raw, false)
}

/// Strictly reduces an `http://` or `https://` URL to `origin + scrubbed_pathname` for
/// `BrowserTarget::Authenticated` (`eval-bcu-04b` §4), redacting OTPs, opaque tokens, and
/// sensitive path-parameter values (e.g. `/otp/526372` -> `/otp/[redacted]`).
pub fn strict_authenticated_origin_pathname(raw: &str) -> Option<String> {
    strict_origin_pathname_inner(raw, true)
}

fn strict_origin_pathname_inner(raw: &str, scrub_auth_path: bool) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let scheme_len = if lower.starts_with("http://") {
        7
    } else if lower.starts_with("https://") {
        8
    } else {
        return None;
    };
    let scheme = &trimmed[..scheme_len];
    let after_scheme = &trimmed[scheme_len..];
    // Cut at the earliest `?` or `#` (or whitespace).
    let no_qf = after_scheme.split(['?', '#', ' ', '\t', '\r', '\n']).next().unwrap_or("");
    let (authority, path) = match no_qf.find('/') {
        Some(idx) => (&no_qf[..idx], &no_qf[idx..]),
        None => (no_qf, "/"),
    };
    // Strip any `user:pass@` userinfo.
    let host = authority.rsplit('@').next().unwrap_or("");
    if host.is_empty() || host == ":" || host.starts_with(':') {
        return None;
    }
    let clean_path = if scrub_auth_path { scrub_authenticated_pathname(path) } else { path.to_owned() };
    Some(truncate_utf8(&format!("{scheme}{host}{clean_path}"), MAX_META_FIELD_BYTES))
}

/// Sanitizes a URL before returning it to agents or logs.
///
/// Always strips userinfo (`user:pass@`) and URL fragments (`#...`). When `strip_all_query` is
/// `true` (e.g. authenticated sessions, failed requests, and diagnostics), strips the entire query
/// string; otherwise redacts values of sensitive query parameters.
pub fn sanitize_url_for_output(raw: &str, strip_all_query: bool) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("ws://")
        || lower.starts_with("wss://")
        || lower.starts_with("devtools://")
        || lower.starts_with("chrome-devtools://")
    {
        return "[redacted-debug-url]".to_owned();
    }
    if strip_all_query {
        return strict_origin_pathname(trimmed).unwrap_or_default();
    }
    // Strip fragment unconditionally.
    let without_frag = trimmed.split('#').next().unwrap_or(trimmed);
    let (base, query_opt) = match without_frag.split_once('?') {
        Some((b, q)) => (b, Some(q)),
        None => (without_frag, None),
    };

    // Strip any `user:pass@` authority prefix.
    let clean_base = if let Some(scheme_end) = base.find("://") {
        let scheme = &base[..scheme_end + 3];
        let after_scheme = &base[scheme_end + 3..];
        let (authority, path) = match after_scheme.find('/') {
            Some(idx) => (&after_scheme[..idx], &after_scheme[idx..]),
            None => (after_scheme, ""),
        };
        let host = authority.rsplit('@').next().unwrap_or(authority);
        format!("{scheme}{host}{path}")
    } else {
        base.to_owned()
    };

    let Some(query) = query_opt else {
        return truncate_utf8(&clean_base, MAX_META_FIELD_BYTES);
    };

    let mut clean_pairs = Vec::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        if let Some((k, v)) = pair.split_once('=') {
            let k_lower = k.to_ascii_lowercase();
            let is_sensitive = SENSITIVE_QUERY_KEYS.iter().any(|needle| k_lower == *needle || k_lower.contains(needle));
            if is_sensitive {
                clean_pairs.push(format!("{k}=[redacted]"));
            } else {
                clean_pairs.push(format!("{k}={v}"));
            }
        } else {
            clean_pairs.push(pair.to_owned());
        }
    }
    if clean_pairs.is_empty() {
        truncate_utf8(&clean_base, MAX_META_FIELD_BYTES)
    } else {
        truncate_utf8(&format!("{clean_base}?{}", clean_pairs.join("&")), MAX_META_FIELD_BYTES)
    }
}

/// Scrubs credentials, cookies, auth headers, CDP/WS URLs, and raw vendor CLI flags from free-form
/// text and bounds the output to `max_bytes`.
pub fn sanitize_text(input: &str, max_bytes: usize) -> String {
    let mut s = input.to_owned();

    // 1. Redact CDP / WebSocket / DevTools URLs.
    for prefix in ["ws://", "wss://", "devtools://", "chrome-devtools://"] {
        s = redact_prefixed_token_ci(&s, prefix, "[redacted-debug-url]");
    }
    // Redact `/devtools/browser/...` or `/devtools/page/...` paths even inside http URLs.
    s = redact_prefixed_token_ci(&s, "/devtools/", "[redacted-devtools]");

    // 2. Redact Authorization / Cookie / Set-Cookie header lines or inline phrases.
    for header in ["authorization:", "proxy-authorization:", "cookie:", "set-cookie:", "x-api-key:", "x-auth-token:"] {
        s = redact_header_value_ci(&s, header);
    }

    // 3. Redact Bearer / Basic tokens.
    for scheme in ["bearer ", "basic "] {
        s = redact_prefixed_token_ci(&s, scheme, "[redacted-auth]");
    }

    // 4. Redact JSON-style secret fields (`"password":"..."`, `"token": "..."`, etc.).
    for key in [
        "password",
        "passwd",
        "passphrase",
        "passcode",
        "pass",
        "pwd",
        "client_secret",
        "secret",
        "private_key",
        "token",
        "access_token",
        "refresh_token",
        "id_token",
        "cookie",
        "cookies",
        "authorization",
        "api_key",
        "apikey",
        "otp",
        "totp",
        "code",
        "session_id",
        "sessionid",
        "sid",
        "signature",
        "sig",
    ] {
        s = redact_json_field_ci(&s, key);
    }

    // 5. Redact key=value secret assignments (`password=...`, `PLAYWRIGHT_MCP_EXTENSION_TOKEN=...`, etc.).
    for key in [
        "playwright_mcp_extension_token=",
        "password=",
        "passwd=",
        "passphrase=",
        "passcode=",
        "pass=",
        "pwd=",
        "client_secret=",
        "secret=",
        "private_key=",
        "access_token=",
        "refresh_token=",
        "id_token=",
        "auth_token=",
        "api_key=",
        "apikey=",
        "token=",
        "cookie=",
        "session_id=",
        "sessionid=",
        "session=",
        "sid=",
        "signature=",
        "sig=",
        "otp=",
        "totp=",
        "code=",
        "pin=",
        "jwt=",
    ] {
        s = redact_kv_ci(&s, key);
    }

    // 6. Redact sensitive vendor Chromium flags that might accidentally appear in child errors.
    for flag in [
        "--user-data-dir=",
        "--remote-debugging-port=",
        "--remote-debugging-pipe",
        "--proxy-server=",
        "--load-extension=",
    ] {
        s = redact_prefixed_token_ci(&s, flag, "[redacted-flag]");
    }

    truncate_utf8(&s, max_bytes)
}

/// Strict host-side scrubber for `BrowserTarget::Authenticated` text fields (`eval-bcu-04b` §4):
/// strips ALL embedded URLs to `origin + scrubbed_pathname`, strips standalone `?query` / `#fragment`
/// tokens, redacts contiguous and grouped 4+ digit numeric sequences (OTPs/PINs/codes such as
/// `654321`, `123 456`, `1 2 3 4 5 6`, `123-456`), and applies [`sanitize_text`].
pub fn sanitize_authenticated_text(input: &str, max_bytes: usize) -> String {
    let urls_stripped = sanitize_embedded_urls_inner(input, true, true);
    let no_qf = strip_query_and_fragment_tokens(&urls_stripped);
    let no_otp = redact_grouped_digit_sequences(&no_qf, 4);
    sanitize_text(&no_otp, max_bytes)
}

/// Strips a failed-request entry in authenticated mode strictly to
/// `<status> <METHOD> <origin><scrubbed_pathname>`.
pub fn sanitize_failed_request_authenticated(entry: &str) -> String {
    let trimmed = entry.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let mut status_or_tag = None;
    let mut method = None;
    let mut origin_path = None;
    for token in trimmed.split_whitespace() {
        if origin_path.is_none() && (token.starts_with("http://") || token.starts_with("https://")) {
            let clean_tok = token.trim_end_matches([')', ']', '>', ',', '"', '\'']);
            origin_path = strict_authenticated_origin_pathname(clean_tok);
            continue;
        }
        if status_or_tag.is_none() {
            if token.len() == 3 && token.bytes().all(|b| b.is_ascii_digit()) {
                status_or_tag = Some(token.to_owned());
                continue;
            }
            if token.eq_ignore_ascii_case("FAILED") {
                status_or_tag = Some("FAILED".to_owned());
                continue;
            }
        }
        if method.is_none()
            && matches!(
                token.to_ascii_uppercase().as_str(),
                "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD" | "OPTIONS"
            )
        {
            method = Some(token.to_ascii_uppercase());
        }
    }
    let s = status_or_tag.unwrap_or_else(|| "FAILED".to_owned());
    let m = method.unwrap_or_else(|| "REQ".to_owned());
    let u = origin_path.unwrap_or_else(|| "[redacted-url]".to_owned());
    truncate_utf8(&format!("{s} {m} {u}"), MAX_ITEM_BYTES)
}

/// Returns byte intervals of CF4 structural tokens (`el-N-N`, `tab-N`, `[gen N]`, URL authority
/// `scheme://host:port`, and `input[type]`/`button[type]`) that 3-byte token scrubbing must
/// preserve while still scrubbing arbitrary hyphenated/underscored page text like `"Code-762"`
/// (`m-5920`).
fn protected_structural_spans(text: &str) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut spans = Vec::new();
    let mut i = 0usize;
    while i < len {
        let prev_alnum = i > 0 && bytes[i - 1].is_ascii_alphanumeric();
        // `el-<digits>-<digits>`
        if !prev_alnum && bytes[i..].starts_with(b"el-") {
            let mut j = i + 3;
            let d1_start = j;
            while j < len && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j > d1_start && j < len && bytes[j] == b'-' {
                j += 1;
                let d2_start = j;
                while j < len && bytes[j].is_ascii_digit() {
                    j += 1;
                }
                if j > d2_start && (j == len || !bytes[j].is_ascii_alphanumeric()) {
                    spans.push((i, j));
                    i = j;
                    continue;
                }
            }
        }
        // `tab-<digits>`
        if !prev_alnum && bytes[i..].starts_with(b"tab-") {
            let mut j = i + 4;
            let d_start = j;
            while j < len && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j > d_start && (j == len || !bytes[j].is_ascii_alphanumeric()) {
                spans.push((i, j));
                i = j;
                continue;
            }
        }
        // `[gen <digits>]`
        if bytes[i..].starts_with(b"[gen ") {
            let mut j = i + 5;
            let d_start = j;
            while j < len && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j > d_start && j < len && bytes[j] == b']' {
                spans.push((i, j + 1));
                i = j + 1;
                continue;
            }
        }
        // `http://host:port` / `https://host:port` (authority ONLY, never the `/path`)
        let scheme_len = if bytes[i..].starts_with(b"http://") {
            7
        } else if bytes[i..].starts_with(b"https://") {
            8
        } else {
            0
        };
        if scheme_len > 0 {
            let mut j = i + scheme_len;
            let mut last_colon = None;
            while j < len && !matches!(bytes[j], b'/' | b')' | b'"' | b'\'' | b' ' | b'\t' | b'\n' | b'\r') {
                if bytes[j] == b':' {
                    last_colon = Some(j);
                }
                j += 1;
            }
            if let Some(colon) = last_colon {
                if colon + 1 < j && bytes[colon + 1..j].iter().all(u8::is_ascii_digit) {
                    spans.push((i, j));
                    i = j;
                    continue;
                }
            }
        }
        // `input[<type>]` / `button[<type>]`
        if !prev_alnum {
            let tag_prefix = if bytes[i..].starts_with(b"input[") {
                6
            } else if bytes[i..].starts_with(b"button[") {
                7
            } else {
                0
            };
            if tag_prefix > 0 {
                let mut j = i + tag_prefix;
                let t_start = j;
                while j < len && (bytes[j].is_ascii_lowercase() || bytes[j] == b'-') {
                    j += 1;
                }
                if j > t_start && j < len && bytes[j] == b']' {
                    spans.push((i, j + 1));
                    i = j + 1;
                    continue;
                }
            }
        }
        i += 1;
    }
    spans
}

/// Replaces `>= 12`-byte prefixes of a long `secret` (>= 16 bytes):
/// - With trailing `"..."` / `"…"` for every long secret (e.g. clipped 37-char snippets).
/// - Even without ellipsis for non-URL secrets (e.g. `maxLength=20` truncated echoes in `title` or
///   page text, `m-5920`).
fn scrub_long_prefix(text: String, secret: &str) -> String {
    if secret.len() < 16 {
        return text;
    }
    let allow_bare_prefix = !secret.starts_with("http://") && !secret.starts_with("https://");
    if !allow_bare_prefix && !text.contains("...") && !text.contains('\u{2026}') {
        return text;
    }
    let mut anchor_end = 12;
    while anchor_end < secret.len() && !secret.is_char_boundary(anchor_end) {
        anchor_end += 1;
    }
    if anchor_end >= secret.len() {
        return text;
    }
    let anchor = &secret[..anchor_end];
    let mut out = String::with_capacity(text.len());
    let mut rest = text.as_str();
    let mut changed = false;
    while let Some(pos) = rest.find(anchor) {
        let candidate = &rest[pos..];
        let mut matched = anchor.len();
        for (c_ch, s_ch) in candidate[anchor.len()..].chars().zip(secret[anchor.len()..].chars()) {
            if c_ch == s_ch {
                matched += c_ch.len_utf8();
            } else {
                break;
            }
        }
        let after = &candidate[matched..];
        let ell_len = if after.starts_with("...") {
            3
        } else if after.starts_with('\u{2026}') {
            '\u{2026}'.len_utf8()
        } else {
            0
        };
        if ell_len > 0 || allow_bare_prefix {
            out.push_str(&rest[..pos]);
            out.push_str("[redacted]");
            rest = &candidate[matched + ell_len..];
            changed = true;
        } else {
            let advance = pos + anchor.len();
            out.push_str(&rest[..advance]);
            rest = &rest[advance..];
        }
    }
    if !changed {
        return text;
    }
    out.push_str(rest);
    out
}

/// Replaces 3-byte secrets bounded by non-alphanumerics (catching `"Code-762"`, `"value=\"762\""`,
/// `"Code_762"`, and standalone `"762"`) while specifically preserving CF4 refs (`el-1-762`,
/// `tab-762`), `[gen N]`, and URL authority ports (`127.0.0.1:57620`, `127.0.0.1:762`) (`m-5920`).
fn scrub_standalone_three_byte(text: String, secret: &str) -> String {
    if !text.contains(secret) {
        return text;
    }
    let spans = protected_structural_spans(&text);
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    let mut changed = false;
    while let Some(rel) = text[cursor..].find(secret) {
        let start = cursor + rel;
        let end = start + secret.len();
        let prev_ok = text[..start].chars().next_back().is_none_or(|c| !c.is_alphanumeric());
        let next_ok = text[end..].chars().next().is_none_or(|c| !c.is_alphanumeric());
        let in_protected = spans.iter().any(|&(ps, pe)| start >= ps && end <= pe);
        if prev_ok && next_ok && !in_protected {
            out.push_str(&text[cursor..start]);
            out.push_str("[redacted]");
            cursor = end;
            changed = true;
        } else {
            let step = text[start..].chars().next().map_or(1, char::len_utf8);
            out.push_str(&text[cursor..start + step]);
            cursor = start + step;
        }
    }
    if !changed {
        return text;
    }
    out.push_str(&text[cursor..]);
    out
}

/// Replaces known `redacted_inputs` longest-first (so overlapping inputs like `"first"` and
/// `"firstCANARYsuffix"` never leak suffixes), also catching long truncated prefixes (with or
/// without ellipsis) and 3-byte tokens outside protected CF4 refs/ports (`m-5903`, `m-5920`).
fn scrub_known_inputs(mut text: String, redacted_inputs: &[&str]) -> String {
    if text.is_empty() || redacted_inputs.is_empty() {
        return text;
    }
    let mut candidates: Vec<String> = Vec::with_capacity(redacted_inputs.len() * 3);
    for raw in redacted_inputs {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        candidates.push(trimmed.to_owned());
        if *raw != trimmed && raw.len() >= 4 {
            candidates.push((*raw).to_owned());
        }
        if trimmed.bytes().any(|b| b.is_ascii_whitespace()) {
            let collapsed = trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
            if collapsed != trimmed && collapsed.len() >= 3 {
                candidates.push(collapsed);
            }
        }
    }
    if candidates.is_empty() {
        return text;
    }
    candidates.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    candidates.dedup();
    for secret in &candidates {
        if secret.len() >= 4 {
            if text.contains(secret.as_str()) {
                text = text.replace(secret.as_str(), "[redacted]");
            }
            text = scrub_long_prefix(text, secret);
        } else if secret.len() == 3 {
            text = scrub_standalone_three_byte(text, secret);
        }
    }
    text
}

fn sanitize_and_scrub_text(input: &str, max_bytes: usize, redacted_inputs: &[&str]) -> String {
    let pre = scrub_known_inputs(input.to_owned(), redacted_inputs);
    let sanitized = sanitize_text(&pre, max_bytes);
    scrub_known_inputs(sanitized, redacted_inputs)
}

fn sanitize_and_scrub_authenticated_text(input: &str, max_bytes: usize, redacted_inputs: &[&str]) -> String {
    let pre = scrub_known_inputs(input.to_owned(), redacted_inputs);
    let sanitized = sanitize_authenticated_text(&pre, max_bytes);
    scrub_known_inputs(sanitized, redacted_inputs)
}

/// Sanitizes an error message before returning it on the wire or logging it.
pub fn sanitize_error_message(msg: &str) -> String {
    sanitize_text(msg, MAX_ERROR_BYTES)
}

/// Installer URLs can contain private registry hosts, download paths and local filenames.
/// Scrub secrets with their full context, then remove entire URL tokens before truncation.
pub(super) fn sanitize_installer_stderr(line: &str, max_bytes: usize) -> String {
    let clean = sanitize_text(line, usize::MAX);
    let redacted = clean
        .split_whitespace()
        .map(|word| if word.contains("://") { "[redacted-url]" } else { word })
        .collect::<Vec<_>>()
        .join(" ");
    truncate_utf8(&redacted, max_bytes)
}

/// What `action` types into the page, to be scrubbed from anything said about it.
pub(super) fn typed_inputs(action: &BrowserAction) -> Vec<&str> {
    match action {
        BrowserAction::Fill { value, .. } => vec![value.as_str()],
        BrowserAction::FillFields { fields } => fields.iter().map(|field| field.value.as_str()).collect(),
        _ => Vec::new(),
    }
}

/// Sanitizes and bounds a [`BrowserActionResult`] before returning it to an agent. The host makes
/// `image` and `download` itself, already bounded, so they pass as they are.
///
/// When `target == BrowserTarget::Authenticated`, strictly enforces `eval-bcu-04b` §4:
/// - `url` reduced strictly to `origin + pathname`
/// - `failure.console_errors` always cleared
/// - `failure.failed_requests` reduced strictly to `<status> <METHOD> <origin><pathname>`
/// - `title`, `observation`, `failing_step`, and `dom_changes` scrubbed of queries, fragments,
///   OTPs/4+ digit runs, and known `Fill` inputs.
pub fn sanitize_action_result(
    mut result: BrowserActionResult,
    target: BrowserTarget,
    redacted_inputs: &[&str],
) -> BrowserActionResult {
    let is_auth = target == BrowserTarget::Authenticated;
    result.target = target;
    result.tab_ref = result.tab_ref.map(|t| truncate_utf8(&t, 64));
    result.open_tabs = result.open_tabs.into_iter().take(MAX_OPEN_TABS).map(|t| truncate_utf8(&t, 64)).collect();

    if is_auth {
        result.url = result
            .url
            .and_then(|u| strict_authenticated_origin_pathname(&u))
            .map(|u| scrub_known_inputs(u, redacted_inputs));
        result.title =
            result.title.map(|t| sanitize_and_scrub_authenticated_text(&t, MAX_AUTH_TITLE_BYTES, redacted_inputs));
        result.observation =
            sanitize_and_scrub_authenticated_text(&result.observation, MAX_OBSERVATION_BYTES, redacted_inputs);
    } else {
        result.url =
            result.url.map(|u| sanitize_url_for_output(&u, false)).map(|u| scrub_known_inputs(u, redacted_inputs));
        result.title = result.title.map(|t| sanitize_and_scrub_text(&t, MAX_META_FIELD_BYTES, redacted_inputs));
        result.observation = sanitize_and_scrub_text(&result.observation, MAX_OBSERVATION_BYTES, redacted_inputs);
    }

    if let Some(failure) = result.failure.take() {
        result.failure = Some(sanitize_failure_diagnostics(failure, target, redacted_inputs));
    }
    if is_auth {
        result.completed_count = None;
        result.failed_index = None;
        result.failed_ref = None;
        result.field_results = None;
    } else {
        result.failed_ref =
            result.failed_ref.map(|r| sanitize_and_scrub_text(&r, MAX_BROWSER_ELEMENT_REF_BYTES, redacted_inputs));
        result.field_results = result.field_results.map(|items| {
            items
                .into_iter()
                .take(MAX_BROWSER_FILL_FIELDS)
                .map(|item| BrowserFillFieldResult {
                    index: item.index,
                    element_ref: sanitize_and_scrub_text(
                        &item.element_ref,
                        MAX_BROWSER_ELEMENT_REF_BYTES,
                        redacted_inputs,
                    ),
                    status: item.status,
                    reason: item.reason.map(|why| sanitize_and_scrub_text(&why, MAX_ITEM_BYTES, redacted_inputs)),
                })
                .collect()
        });
    }
    result
}

/// Sanitizes and bounds [`BrowserFailureDiagnostics`].
pub fn sanitize_failure_diagnostics(
    failure: BrowserFailureDiagnostics,
    target: BrowserTarget,
    redacted_inputs: &[&str],
) -> BrowserFailureDiagnostics {
    if target == BrowserTarget::Authenticated {
        return BrowserFailureDiagnostics {
            failing_step: sanitize_and_scrub_authenticated_text(&failure.failing_step, MAX_ITEM_BYTES, redacted_inputs),
            // Never forward raw console messages in authenticated mode (`eval-bcu-04b` §4).
            console_errors: Vec::new(),
            failed_requests: failure
                .failed_requests
                .into_iter()
                .take(MAX_FAILURE_ITEMS)
                .map(|r| scrub_known_inputs(sanitize_failed_request_authenticated(&r), redacted_inputs))
                .collect(),
            dom_changes: failure
                .dom_changes
                .into_iter()
                .take(MAX_FAILURE_ITEMS)
                .map(|d| sanitize_and_scrub_authenticated_text(&d, MAX_ITEM_BYTES, redacted_inputs))
                .collect(),
        };
    }

    BrowserFailureDiagnostics {
        failing_step: sanitize_and_scrub_text(&failure.failing_step, MAX_ITEM_BYTES, redacted_inputs),
        console_errors: failure
            .console_errors
            .into_iter()
            .take(MAX_FAILURE_ITEMS)
            .map(|e| sanitize_and_scrub_text(&e, MAX_ITEM_BYTES, redacted_inputs))
            .collect(),
        failed_requests: failure
            .failed_requests
            .into_iter()
            .take(MAX_FAILURE_ITEMS)
            .map(|r| {
                let pre = scrub_known_inputs(r, redacted_inputs);
                let scrubbed = sanitize_embedded_urls(&pre, true);
                sanitize_and_scrub_text(&scrubbed, MAX_ITEM_BYTES, redacted_inputs)
            })
            .collect(),
        dom_changes: failure
            .dom_changes
            .into_iter()
            .take(MAX_FAILURE_ITEMS)
            .map(|d| sanitize_and_scrub_text(&d, MAX_ITEM_BYTES, redacted_inputs))
            .collect(),
    }
}

/// Sanitizes and bounds a [`BrowserDiagnosticResult`].
pub fn sanitize_diagnostic_result(mut result: BrowserDiagnosticResult) -> BrowserDiagnosticResult {
    result.url = result.url.and_then(|u| strict_origin_pathname(&u));
    result.summary = sanitize_text(&result.summary, MAX_DIAG_SUMMARY_BYTES);
    result.issues = result
        .issues
        .into_iter()
        .take(MAX_DIAG_ISSUES)
        .map(|i| sanitize_text(&sanitize_embedded_urls(&i, true), MAX_ITEM_BYTES))
        .collect();
    result
}

/// Sanitizes any `http://` / `https://` URLs embedded in a single log/request line.
fn sanitize_embedded_urls(line: &str, strip_all_query: bool) -> String {
    sanitize_embedded_urls_inner(line, strip_all_query, false)
}

fn sanitize_embedded_urls_inner(line: &str, strip_all_query: bool, scrub_auth_path: bool) -> String {
    let mut out = String::with_capacity(line.len());
    let mut cursor = 0;
    while cursor < line.len() {
        let rest = &line[cursor..];
        let next_http = rest.find("http://");
        let next_https = rest.find("https://");
        let found = match (next_http, next_https) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        let Some(rel) = found else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..rel]);
        let url_start = cursor + rel;
        let url_rest = &line[url_start..];
        let url_len = url_rest
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ')' | ']' | '>' | ','))
            .unwrap_or(url_rest.len());
        let raw_url = &url_rest[..url_len];
        if scrub_auth_path {
            out.push_str(&strict_authenticated_origin_pathname(raw_url).unwrap_or_default());
        } else {
            out.push_str(&sanitize_url_for_output(raw_url, strip_all_query));
        }
        cursor = url_start + url_len;
    }
    out
}

/// Strips any `?key=val...` or `#fragment...` suffixes from text in authenticated mode.
fn strip_query_and_fragment_tokens(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'?' || bytes[i] == b'#' {
            // Skip until whitespace or closing delimiter.
            i += 1;
            while i < bytes.len()
                && !bytes[i].is_ascii_whitespace()
                && !matches!(bytes[i], b'"' | b'\'' | b')' | b']' | b'>' | b',')
            {
                i += 1;
            }
            continue;
        }
        let ch = input[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Redacts contiguous or grouped runs of `min_digits` or more ASCII digits separated only by ASCII
/// spaces, hyphens, or dots (e.g. `654321`, `123 456`, `1 2 3 4 5 6`, `123-456` -> `[redacted-code]`),
/// while leaving short element refs like `[el-1-2]`, `[el-12-34]`, `[gen 1]`, and HTTP status codes
/// (`401`) intact.
fn redact_grouped_digit_sequences(input: &str, min_digits: usize) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            // Preserve structural host element refs at line start (`[el-<gen>-<idx>]`).
            let at_el_ref_prefix = (i == 4 && input.starts_with("[el-")) || (i >= 5 && input[..i].ends_with("\n[el-"));
            if at_el_ref_prefix {
                let mut j = i;
                let mut gen_digits = 0usize;
                while j < bytes.len() && bytes[j].is_ascii_digit() {
                    gen_digits += 1;
                    j += 1;
                }
                if (1..=3).contains(&gen_digits) && j < bytes.len() && bytes[j] == b'-' {
                    j += 1;
                    let mut idx_digits = 0usize;
                    while j < bytes.len() && bytes[j].is_ascii_digit() {
                        idx_digits += 1;
                        j += 1;
                    }
                    if (1..=3).contains(&idx_digits) && j < bytes.len() && bytes[j] == b']' {
                        out.push_str(&input[i..j]);
                        i = j;
                        continue;
                    }
                }
            }

            let start = i;
            let mut end = i;
            let mut digits = 0usize;
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                digits += 1;
                end += 1;
            }
            loop {
                if end >= bytes.len() {
                    break;
                }
                let mut k = end;
                while k < bytes.len() && matches!(bytes[k], b' ' | b'-' | b'.') {
                    k += 1;
                }
                if k > end && k < bytes.len() && bytes[k].is_ascii_digit() {
                    end = k;
                    while end < bytes.len() && bytes[end].is_ascii_digit() {
                        digits += 1;
                        end += 1;
                    }
                } else {
                    break;
                }
            }

            if digits >= min_digits {
                out.push_str("[redacted-code]");
            } else {
                out.push_str(&input[start..end]);
            }
            i = end;
            continue;
        }
        let ch = input[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Verifies that `target` is strictly a real (non-symlink) path located directly inside `root`,
/// and that `root` itself is not a symlink.
pub fn verify_path_under_root(root: &Path, target: &Path) -> Result<(), String> {
    if let Ok(root_meta) = std::fs::symlink_metadata(root) {
        if root_meta.file_type().is_symlink() {
            return Err("managed root directory must not be a symlink".to_owned());
        }
    }
    if let Ok(target_meta) = std::fs::symlink_metadata(target) {
        if target_meta.file_type().is_symlink() {
            return Err("refusing to operate on symlinked browser directory".to_owned());
        }
    }
    let Some(parent) = target.parent() else {
        return Err("target path has no parent directory".to_owned());
    };
    if root.exists() && parent.exists() {
        let canon_root = std::fs::canonicalize(root).map_err(|e| format!("failed to canonicalize root: {e}"))?;
        let canon_parent =
            std::fs::canonicalize(parent).map_err(|e| format!("failed to canonicalize target parent: {e}"))?;
        if !canon_parent.starts_with(&canon_root) {
            return Err("target path escapes host-owned browser root".to_owned());
        }
    }
    Ok(())
}

fn redact_prefixed_token_ci(input: &str, prefix_lower: &str, replacement: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0;
    while cursor < input.len() {
        let rest = &input[cursor..];
        let rest_lower = rest.to_ascii_lowercase();
        let Some(pos) = rest_lower.find(prefix_lower) else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..pos]);
        out.push_str(replacement);
        let after_prefix = &rest[pos + prefix_lower.len()..];
        let token_len = after_prefix
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ')' | ']' | '}' | ',' | ';' | '>'))
            .unwrap_or(after_prefix.len());
        cursor += pos + prefix_lower.len() + token_len;
    }
    out
}

fn redact_header_value_ci(input: &str, header_lower: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0;
    while cursor < input.len() {
        let rest = &input[cursor..];
        let rest_lower = rest.to_ascii_lowercase();
        let Some(pos) = rest_lower.find(header_lower) else {
            out.push_str(rest);
            break;
        };
        let header_end = pos + header_lower.len();
        out.push_str(&rest[..header_end]);
        out.push_str(" [redacted]");
        let after = &rest[header_end..];
        let val_len = after.find(['\r', '\n', ';', ',', '}']).unwrap_or(after.len());
        cursor += header_end + val_len;
    }
    out
}

fn redact_kv_ci(input: &str, key_eq_lower: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0;
    while cursor < input.len() {
        let rest = &input[cursor..];
        let rest_lower = rest.to_ascii_lowercase();
        let Some(pos) = rest_lower.find(key_eq_lower) else {
            out.push_str(rest);
            break;
        };
        // Avoid matching the middle of an unrelated identifier when preceded by ASCII alphanumeric.
        let prev_is_ident = pos > 0 && rest.as_bytes()[pos - 1].is_ascii_alphanumeric();
        let key_end = pos + key_eq_lower.len();
        if prev_is_ident {
            out.push_str(&rest[..key_end]);
            cursor += key_end;
            continue;
        }
        out.push_str(&rest[..key_end]);
        out.push_str("[redacted]");
        let after = &rest[key_end..];
        let val_len = scan_kv_value_len(after);
        cursor += key_end + val_len;
    }
    out
}

fn redact_json_field_ci(input: &str, key_lower: &str) -> String {
    let needle = format!("\"{key_lower}\"");
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0;
    while cursor < input.len() {
        let rest = &input[cursor..];
        let rest_lower = rest.to_ascii_lowercase();
        let Some(pos) = rest_lower.find(&needle) else {
            out.push_str(rest);
            break;
        };
        let after_key_idx = pos + needle.len();
        let after_key = &rest[after_key_idx..];
        let ws_and_colon = after_key.trim_start();
        let Some(after_colon) = ws_and_colon.strip_prefix(':') else {
            out.push_str(&rest[..after_key_idx]);
            cursor += after_key_idx;
            continue;
        };
        let after_colon_ws = after_colon.trim_start();
        if let Some(in_quote) = after_colon_ws.strip_prefix('"') {
            let mut escaped = false;
            let mut end_rel = None;
            for (i, ch) in in_quote.char_indices() {
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    end_rel = Some(i);
                    break;
                }
            }
            if let Some(end_idx) = end_rel {
                out.push_str(&rest[..after_key_idx]);
                out.push_str(":\"[redacted]\"");
                let consumed_after_key = (after_key.len() - in_quote.len()) + end_idx + 1;
                cursor += after_key_idx + consumed_after_key;
                continue;
            }
        }
        out.push_str(&rest[..after_key_idx]);
        cursor += after_key_idx;
    }
    out
}

fn scan_kv_value_len(after: &str) -> usize {
    let mut pos = 0;
    while pos < after.len() {
        if after[pos..].starts_with("[redacted") {
            if let Some(rel_end) = after[pos..].find(']') {
                pos += rel_end + 1;
                continue;
            }
        }
        let ch = after[pos..].chars().next().unwrap_or(' ');
        if ch.is_whitespace() || matches!(ch, '&' | ';' | ',' | '"' | '\'' | ')' | ']' | '}') {
            break;
        }
        pos += ch.len_utf8();
    }
    pos
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installer_stderr_redacts_urls_before_limiting_the_hint() {
        let line =
            "failed https://example.invalid/private HTTP://[::1]:8080/a,b file:///Users/me/cache password=hidden";
        assert_eq!(
            sanitize_installer_stderr(line, 80),
            "failed [redacted-url] [redacted-url] [redacted-url] password=[redacted]"
        );
    }

    #[test]
    fn sanitize_text_redacts_password_and_secret_aliases_in_kv_and_json() {
        let kv_input = "pwd=CANARY_PWD pass=CANARY_PASS passphrase=CANARY_PHRASE passcode=CANARY_PCODE sid=CANARY_SID sessionid=CANARY_SESSID client_secret=CANARY_CSEC private_key=CANARY_PKEY sig=CANARY_SIG signature=CANARY_SIGNATURE bypass=safe_ok";
        let kv_out = sanitize_text(kv_input, 2048);
        for canary in [
            "CANARY_PWD",
            "CANARY_PASS",
            "CANARY_PHRASE",
            "CANARY_PCODE",
            "CANARY_SID",
            "CANARY_SESSID",
            "CANARY_CSEC",
            "CANARY_PKEY",
            "CANARY_SIG",
            "CANARY_SIGNATURE",
        ] {
            assert!(!kv_out.contains(canary), "KV canary {canary} leaked: {kv_out}");
        }
        assert!(kv_out.contains("bypass=safe_ok"), "unrelated key must stay intact: {kv_out}");

        let json_input = r#"{"pwd":"J_PWD","pass":"J_PASS","passphrase":"J_PHRASE","passcode":"J_PCODE","sid":"J_SID","name":"Alice"}"#;
        let json_out = sanitize_text(json_input, 2048);
        for canary in ["J_PWD", "J_PASS", "J_PHRASE", "J_PCODE", "J_SID"] {
            assert!(!json_out.contains(canary), "JSON canary {canary} leaked: {json_out}");
        }
        assert!(json_out.contains("\"name\":\"Alice\""), "non-secret JSON field must stay intact: {json_out}");
    }

    #[test]
    fn sanitize_authenticated_text_redacts_grouped_otps_and_preserves_refs() {
        let obs = "Page: Account (https://app.example.test/account) [gen 1]\n[el-1-2] button \"Save\"\n[el-12-34] button \"Delete\"\nCode 123 456 and 1 2 3 4 5 6 and 123-456 and 123 - 456 and 1 2 - 3 4 and 78.90.12 and pwd=CANARY_PWD_123";
        let out = sanitize_authenticated_text(obs, 4096);
        assert!(out.contains("[gen 1]"), "generation tag must remain intact: {out}");
        assert!(out.contains("[el-1-2] button \"Save\""), "short element ref must remain intact: {out}");
        assert!(out.contains("[el-12-34] button \"Delete\""), "element ref must remain intact: {out}");
        assert!(out.contains("[redacted-code]"), "grouped OTPs must map to [redacted-code]: {out}");
        for forbidden in ["123 456", "1 2 3 4 5 6", "123-456", "123 - 456", "1 2 - 3 4", "78.90.12", "CANARY_PWD_123"] {
            assert!(!out.contains(forbidden), "OTP/secret canary {forbidden:?} leaked: {out}");
        }
    }
}
