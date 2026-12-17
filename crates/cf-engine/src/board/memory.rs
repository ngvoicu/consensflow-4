//! Project-scoped CF4 Memory (`[OE-05]`, `[OE-06]`, `B1`, `m-4627`) and blind-review isolation
//! helpers (`B2`).
//!
//! Strictly model-free Variant A: pure-Rust diacritic/case normalization (zero external crates),
//! locked `B1` summary hygiene, pre-authorized project-local search with zero cross-project
//! corpus/BM25 leakage, immutable historical author snapshots, and atomic `task_finish` /
//! `task_check` contribution support.

use std::collections::HashSet;

use cf_ledger::{Member, MemoryRecord, NewMemoryRecord, Party, Project, Task};
use cf_proto::board::{task_label, PERSON};
use cf_proto::memory::{
    memory_label, parse_memory_label, MemoryAttempt, MemoryBasis, MemoryContribution, MemoryFreshness, MemoryKind,
    MemoryLimitation, MemoryOrigin, MemoryRecordView, MemorySavedAck, MemoryScope, MemorySearchHit, MemoryTopic,
    MemoryVerdict, MemoryWithdrawnAck, MEMORY_QUERY_MAX_BYTES, MEMORY_QUERY_MAX_TERMS, MEMORY_SEARCH_DEFAULT_LIMIT,
    MEMORY_SEARCH_MAX_LIMIT, MEMORY_SUMMARY_MAX_BYTES,
};
use cf_proto::{BoardView, MemberRole, TaskOutcome, TaskState, TaskView};

use super::{in_hand, refused, Board, BoardError, Caller};

/// Input for [`Board::memory_save`].
#[derive(Debug, Clone)]
pub struct MemorySaveInput<'a> {
    pub kind: MemoryKind,
    pub topic: MemoryTopic,
    pub summary: Option<&'a str>,
    pub basis: Option<MemoryBasis>,
    pub limitation: Option<MemoryLimitation>,
    pub attempt: Option<MemoryAttempt>,
    pub verdict: Option<MemoryVerdict>,
    pub task_id: Option<i64>,
    pub supersedes_seq: Option<i64>,
}

/// Input for [`Board::memory_search`].
#[derive(Debug, Clone, Default)]
pub struct MemorySearchQuery<'a> {
    pub query: Option<&'a str>,
    pub task_id: Option<i64>,
    pub kind: Option<MemoryKind>,
    pub topic: Option<MemoryTopic>,
    pub handle_seq: Option<i64>,
    pub history: bool,
    pub limit: Option<u32>,
}

/// Output of [`Board::memory_search`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemorySearchResult {
    pub hits: Vec<MemorySearchHit>,
    pub total_matched: u32,
    pub truncated: bool,
}

/// Pre-validated memory contribution ready to be persisted inside the same `ledger.atomic(...)`
/// transaction as `task_finish` or `task_check`.
#[derive(Debug, Clone)]
pub(super) struct PreparedTaskMemory {
    pub project_id: i64,
    pub author_id: Option<i64>,
    pub author_name: String,
    pub author_role: String,
    pub origin: MemoryOrigin,
    pub kind: MemoryKind,
    pub topic: MemoryTopic,
    pub summary: Option<String>,
    pub limitation: MemoryLimitation,
    pub basis: MemoryBasis,
    pub attempt: Option<MemoryAttempt>,
    pub verdict: Option<MemoryVerdict>,
    pub supersedes_id: Option<i64>,
}

/// Which maintenance mutation is being authorized by [`Board::authorize_memory_maintenance`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MemoryMaintenanceOp {
    Supersede,
    Withdraw,
}

fn map_memory_ledger_err(err: cf_ledger::LedgerError, cross_project_msg: &str) -> BoardError {
    match err {
        cf_ledger::LedgerError::MemoryAlreadySuperseded => {
            BoardError::Refused("this memory record has already been superseded".to_owned())
        }
        cf_ledger::LedgerError::MemoryAlreadyWithdrawn => {
            BoardError::Refused("this memory record has already been withdrawn".to_owned())
        }
        cf_ledger::LedgerError::MemoryCrossProject(_) => BoardError::Refused(cross_project_msg.to_owned()),
        other => BoardError::Ledger(other),
    }
}

/// Returns `true` if `ch` is a Unicode combining diacritical mark that should be stripped during
/// diacritic-insensitive lexical search.
const fn is_combining_mark(ch: char) -> bool {
    matches!(
        ch,
        '\u{0300}'..='\u{036F}'
            | '\u{1AB0}'..='\u{1AFF}'
            | '\u{1DC0}'..='\u{1DFF}'
            | '\u{20D0}'..='\u{20FF}'
            | '\u{FE20}'..='\u{FE2F}'
    )
}

/// Folds common precomposed Latin/European/Greek accented letters and ligatures (after lowercasing)
/// into base letters while preserving all non-Latin scripts cleanly.
const fn fold_precomposed_lower(ch: char) -> Option<&'static str> {
    match ch {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' | 'ǎ' | 'ǻ' | 'ạ' | 'ả' | 'ấ' | 'ầ' | 'ẩ' | 'ẫ' | 'ậ'
        | 'ắ' | 'ằ' | 'ẳ' | 'ẵ' | 'ặ' => Some("a"),
        'æ' | 'ǽ' => Some("ae"),
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => Some("c"),
        'ď' | 'đ' | 'ð' => Some("d"),
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' | 'ẹ' | 'ẻ' | 'ẽ' | 'ế' | 'ề' | 'ể' | 'ễ' | 'ệ' => {
            Some("e")
        }
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => Some("g"),
        'ĥ' | 'ħ' => Some("h"),
        'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' | 'ǐ' | 'ỉ' | 'ị' => Some("i"),
        'ĳ' => Some("ij"),
        'ĵ' => Some("j"),
        'ķ' | 'ĸ' => Some("k"),
        'ĺ' | 'ļ' | 'ľ' | 'ŀ' | 'ł' => Some("l"),
        'ñ' | 'ń' | 'ņ' | 'ň' | 'ŉ' | 'ŋ' => Some("n"),
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ŏ' | 'ő' | 'ǒ' | 'ǿ' | 'ọ' | 'ỏ' | 'ố' | 'ồ' | 'ổ' | 'ỗ' | 'ộ'
        | 'ớ' | 'ờ' | 'ở' | 'ỡ' | 'ợ' => Some("o"),
        'œ' => Some("oe"),
        'ŕ' | 'ŗ' | 'ř' => Some("r"),
        'ś' | 'ŝ' | 'ş' | 'š' | 'ș' | 'ſ' => Some("s"),
        'ß' => Some("ss"),
        'ţ' | 'ť' | 'ŧ' | 'ț' => Some("t"),
        'þ' => Some("th"),
        'ù' | 'ú' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' | 'ǔ' | 'ǖ' | 'ǘ' | 'ǚ' | 'ǜ' | 'ụ' | 'ủ' | 'ứ'
        | 'ừ' | 'ử' | 'ữ' | 'ự' => Some("u"),
        'ŵ' => Some("w"),
        'ý' | 'ÿ' | 'ŷ' | 'ỳ' | 'ỵ' | 'ỷ' | 'ỹ' => Some("y"),
        'ź' | 'ż' | 'ž' => Some("z"),
        // Greek monotonic/dialytika accents.
        'ά' => Some("α"),
        'έ' => Some("ε"),
        'ή' => Some("η"),
        'ί' | 'ϊ' | 'ΐ' => Some("ι"),
        'ό' => Some("ο"),
        'ύ' | 'ϋ' | 'ΰ' => Some("υ"),
        'ώ' => Some("ω"),
        _ => None,
    }
}

/// Pure-Rust diacritic + case normalizer (`m-4627`, zero external crates).
///
/// Lowercases Unicode text, strips combining diacritical marks, folds common precomposed
/// Latin/European accented letters, preserves non-Latin scripts, and collapses whitespace to single
/// ASCII spaces.
pub fn normalize_search_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut pending_space = false;
    for ch in input.chars() {
        if is_combining_mark(ch) {
            continue;
        }
        if ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        for lower in ch.to_lowercase() {
            if is_combining_mark(lower) {
                continue;
            }
            if let Some(folded) = fold_precomposed_lower(lower) {
                out.push_str(folded);
            } else {
                out.push(lower);
            }
        }
    }
    out
}

/// Tokenizes a free-text memory search query into deduplicated diacritic/case-normalized terms,
/// preserving internal hyphens/underscores (e.g., `t-17`, `m-3`, `not_run`, `model-free`).
pub fn tokenize_query(query: &str) -> Vec<String> {
    let normalized = normalize_search_text(query);
    let mut terms = Vec::new();
    let mut seen = HashSet::new();
    for raw in normalized.split(|ch: char| !(ch.is_alphanumeric() || ch == '-' || ch == '_')) {
        let token = raw.trim_matches(|ch: char| ch == '-' || ch == '_');
        if token.is_empty() {
            continue;
        }
        if seen.insert(token.to_owned()) {
            terms.push(token.to_owned());
        }
    }
    terms
}

/// Tokenizes normalized record text into searchable word-boundary tokens, including both full
/// hyphen/underscore compounds (`model-free`, `not_run`, `t-17`) and their sub-words (`model`,
/// `free`, `not`, `run`).
fn tokenize_text_words(normalized: &str) -> Vec<String> {
    let mut words = Vec::new();
    for raw in normalized.split(|ch: char| !(ch.is_alphanumeric() || ch == '-' || ch == '_')) {
        let token = raw.trim_matches(|ch: char| ch == '-' || ch == '_');
        if token.is_empty() {
            continue;
        }
        words.push(token.to_owned());
        if token.contains('-') || token.contains('_') {
            for part in token.split(['-', '_']).filter(|part| !part.is_empty()) {
                words.push(part.to_owned());
            }
        }
    }
    words
}

/// Collapses punctuation outside alphanumeric characters to single spaces for normalized phrase
/// comparison (`"model-free search"` matches phrase `"model free search"` and vice versa).
fn phrase_skeleton(normalized: &str) -> String {
    let mut out = String::with_capacity(normalized.len());
    let mut pending_space = false;
    for ch in normalized.chars() {
        if ch.is_alphanumeric() {
            if pending_space {
                out.push(' ');
                pending_space = false;
            }
            out.push(ch);
        } else if !out.is_empty() {
            pending_space = true;
        }
    }
    out
}

/// Checks whether `haystack` contains `needle` at word/token boundaries (or directly for scripts
/// without ASCII word separators).
fn contains_phrase(norm_summary: &str, norm_query: &str) -> bool {
    if norm_query.is_empty() {
        return false;
    }
    if contains_bounded_substring(norm_summary, norm_query) {
        return true;
    }
    let skel_hay = phrase_skeleton(norm_summary);
    let skel_needle = phrase_skeleton(norm_query);
    !skel_needle.is_empty() && contains_bounded_substring(&skel_hay, &skel_needle)
}

fn contains_bounded_substring(haystack: &str, needle: &str) -> bool {
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(needle) {
        let abs = start + pos;
        let end = abs + needle.len();
        let before_ok = haystack[..abs].chars().next_back().is_none_or(|ch| !ch.is_alphanumeric());
        let after_ok = haystack[end..].chars().next().is_none_or(|ch| !ch.is_alphanumeric());
        if before_ok && after_ok {
            return true;
        }
        // Advance by one UTF-8 character.
        let step = haystack[abs..].chars().next().map_or(1, char::len_utf8);
        start = abs + step;
    }
    false
}

/// Validates and normalizes an intentional plain-text memory `summary` (`B1`).
///
/// - Rejects control characters (other than whitespace `\n`, `\r`, `\t`).
/// - Collapses runs of whitespace to single spaces and trims outer whitespace.
/// - Rejects empty-after-trim summaries.
/// - Enforces `<= MEMORY_SUMMARY_MAX_BYTES` (1,024 UTF-8 bytes).
/// - Rejects obvious credential/secret patterns and provider quota/diagnostics dumps without
///   ever echoing the rejected content in error messages.
pub fn validate_memory_summary(raw: &str) -> Result<String, BoardError> {
    if raw.chars().any(|ch| ch.is_control() && !matches!(ch, '\n' | '\r' | '\t')) {
        return refused("memory summary cannot contain control characters");
    }
    let normalized: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty() {
        return refused("memory summary cannot be empty; omit summary to save structured fields only");
    }
    if normalized.len() > MEMORY_SUMMARY_MAX_BYTES {
        return refused(format!(
            "memory summary exceeds the {MEMORY_SUMMARY_MAX_BYTES}-byte UTF-8 limit ({} bytes)",
            normalized.len()
        ));
    }
    if looks_like_secret(&normalized) {
        return refused(
            "memory summary was rejected because it appears to contain credentials or secret material (omitted from \
             error)",
        );
    }
    if looks_like_quota_or_diagnostics(&normalized) {
        return refused(
            "memory summary was rejected because it appears to contain provider quota, billing, or diagnostic output \
             (omitted from error)",
        );
    }
    Ok(normalized)
}

fn is_token_boundary_before(text: &str, byte_idx: usize) -> bool {
    text[..byte_idx].chars().next_back().is_none_or(|ch| !(ch.is_ascii_alphanumeric() || ch == '_'))
}

fn is_token_boundary_after(text: &str, byte_idx: usize) -> bool {
    text[byte_idx..].chars().next().is_none_or(|ch| !(ch.is_ascii_alphanumeric() || ch == '_'))
}

/// Returns `true` when `s` starts with a canonical 36-char hyphenated UUID (`8-4-4-4-12` hex
/// digits) followed immediately by a token boundary.
fn starts_with_uuid_token(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() < 36 {
        return false;
    }
    for (idx, &b) in bytes[..36].iter().enumerate() {
        let is_dash = matches!(idx, 8 | 13 | 18 | 23);
        if is_dash {
            if b != b'-' {
                return false;
            }
        } else if !b.is_ascii_hexdigit() {
            return false;
        }
    }
    is_token_boundary_after(s, 36)
}

fn is_secret_identifier(ident: &str) -> bool {
    const SUFFIXES: &[&str] = &[
        "cf4_pass",
        "cf4_member",
        "password",
        "passwd",
        "secret",
        "token",
        "api_key",
        "api-key",
        "apikey",
        "private_key",
        "private-key",
        "access_key",
        "access-key",
        "client_secret",
        "client-secret",
        "secret_key",
        "secret-key",
        "auth_token",
        "auth-token",
    ];
    SUFFIXES.iter().any(|suffix| {
        ident == *suffix
            || ident.strip_suffix(suffix).is_some_and(|prefix| prefix.ends_with('_') || prefix.ends_with('-'))
    })
}

/// Returns `(ident_start_byte, &before[ident_start_byte..])` for the trailing ASCII identifier
/// (`[A-Za-z0-9_-]*`) in `before`, advancing past any preceding UTF-8 delimiter by `ch.len_utf8()`
/// so slicing always lands on a valid UTF-8 character boundary.
fn trailing_ascii_ident(before: &str) -> (usize, &str) {
    let start = before
        .char_indices()
        .rev()
        .find(|&(_, ch)| !(ch.is_ascii_alphanumeric() || ch == '_' || ch == '-'))
        .map_or(0, |(idx, ch)| idx + ch.len_utf8());
    (start, &before[start..])
}

fn looks_like_secret(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();

    // PEM / private key headers (`BEGIN ... PRIVATE KEY`).
    if let Some(begin_pos) = lower.find("begin ") {
        if lower[begin_pos..].contains("private key") {
            return true;
        }
    }

    // CF4 runtime secrets / identity env assignments & bare host run-grants (`rg-<UUID>`) or
    // legacy member pass tokens (`s-<UUID>`).
    if lower.contains("cf4_pass=") || lower.contains("cf4_member=") {
        return true;
    }
    for prefix in ["rg-", "s-"] {
        let mut scan = 0;
        while let Some(pos) = lower[scan..].find(prefix) {
            let abs = scan + pos;
            let after = abs + prefix.len();
            if is_token_boundary_before(&lower, abs) && starts_with_uuid_token(&lower[after..]) {
                return true;
            }
            scan = after;
        }
    }

    // Embedded credentials in ANY URL (`scheme://user:pass@host`) — scan all `://` occurrences.
    // RFC 3986 §3.2 terminates authority at `/`, `?`, `#` (or enclosing whitespace / `"` / `<` / `>`),
    // NOT at `)` or `'` which are valid RFC 3986 userinfo/password characters.
    let mut url_scan = 0;
    while let Some(rel) = text[url_scan..].find("://") {
        let scheme_pos = url_scan + rel;
        let rest = &text[scheme_pos + 3..];
        let authority = rest
            .split(|ch: char| ch.is_whitespace() || matches!(ch, '/' | '?' | '#' | '"' | '<' | '>'))
            .next()
            .unwrap_or("");
        if let Some((userinfo, raw_host)) = authority.rsplit_once('@') {
            let host = raw_host.trim_end_matches([')', ']', '}', '\'', ',', ';', '.']);
            if !host.is_empty() && userinfo.contains(':') {
                return true;
            }
        }
        url_scan = scheme_pos + 3;
    }

    // Prefixed env/config assignments with secret suffixes (e.g. `DB_PASSWORD=...`,
    // `AWS_SECRET_ACCESS_KEY=...`, `STRIPE_API_KEY=...`, `GITHUB_TOKEN=...`), plus quoted JSON
    // key/value pairs for those same secret identifiers (e.g. `"CF4_MEMBER": "..."`,
    // `"DB_PASSWORD": "..."`).
    for (eq_pos, _) in text.match_indices('=') {
        let before = text[..eq_pos].trim_end().trim_end_matches(['"', '\'']);
        let (_, raw_ident) = trailing_ascii_ident(before);
        let ident = raw_ident.to_ascii_lowercase();
        if !ident.is_empty() && is_secret_identifier(&ident) {
            let val = text[eq_pos + 1..].trim_start().trim_start_matches(['"', '\'']);
            if val.chars().next().is_some_and(|ch| !ch.is_whitespace() && !matches!(ch, ',' | '}' | ']')) {
                return true;
            }
        }
    }
    for (colon_pos, _) in text.match_indices(':') {
        let before_raw = text[..colon_pos].trim_end();
        let key_quoted = before_raw.ends_with(['"', '\'']);
        let before = before_raw.trim_end_matches(['"', '\'']);
        let (ident_start, raw_ident) = trailing_ascii_ident(before);
        let ident = raw_ident.to_ascii_lowercase();
        let key_properly_quoted = key_quoted && before[..ident_start].ends_with(['"', '\'']);
        if !ident.is_empty() && is_secret_identifier(&ident) {
            let raw_after = text[colon_pos + 1..].trim_start();
            let val_quoted = raw_after.starts_with(['"', '\'']);
            if key_properly_quoted || val_quoted {
                let val = raw_after.trim_start_matches(['"', '\'']);
                if val
                    .chars()
                    .next()
                    .is_some_and(|ch| !ch.is_whitespace() && !matches!(ch, '"' | '\'' | ',' | '}' | ']'))
                {
                    return true;
                }
            }
        }
    }

    // Bearer tokens (`Bearer <credential>`).
    let bearer_prose_nouns = [
        "a",
        "an",
        "and",
        "auth",
        "authentication",
        "authorization",
        "based",
        "by",
        "check",
        "checks",
        "flow",
        "for",
        "format",
        "from",
        "handling",
        "header",
        "headers",
        "if",
        "in",
        "is",
        "middleware",
        "mode",
        "not",
        "of",
        "on",
        "only",
        "or",
        "parsing",
        "prefix",
        "scheme",
        "strategy",
        "support",
        "the",
        "to",
        "token",
        "tokens",
        "validation",
        "was",
        "when",
        "with",
    ];
    let mut scan = 0;
    while let Some(pos) = lower[scan..].find("bearer ") {
        let abs = scan + pos;
        let after = abs + "bearer ".len();
        if is_token_boundary_before(&lower, abs) {
            let next_raw = text[after..].split_whitespace().next().unwrap_or("");
            let next = next_raw.trim_matches(|ch: char| matches!(ch, '"' | '\'' | ',' | ';' | ')' | ']' | '}'));
            let next_lower = next.to_ascii_lowercase();
            let preceded_by_auth = lower[..abs].trim_end().ends_with("authorization:");
            if !next.is_empty()
                && (preceded_by_auth || (!bearer_prose_nouns.contains(&next_lower.as_str()) && next.len() >= 4))
            {
                return true;
            }
        }
        scan = after;
    }

    // Well-known secret token prefixes (checked at token boundaries).
    let prefixed_tokens: &[(&str, usize, bool)] = &[
        // (prefix, minimum suffix chars, case_sensitive)
        ("sk-", 6, true),
        ("ghp_", 6, true),
        ("github_pat_", 6, true),
        ("AKIA", 6, true),
        ("xoxb-", 5, true),
        ("xoxp-", 5, true),
        ("AIza", 6, true),
        ("glpat-", 6, true),
        ("npm_", 6, true),
        ("pypi-", 6, true),
    ];
    for &(prefix, min_rest, case_sensitive) in prefixed_tokens {
        let hay = if case_sensitive { text } else { &lower };
        let mut idx = 0;
        while let Some(pos) = hay[idx..].find(prefix) {
            let abs = idx + pos;
            let after = abs + prefix.len();
            if is_token_boundary_before(hay, abs) {
                let rest_len = text[after..]
                    .chars()
                    .take_while(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-'))
                    .count();
                if rest_len >= min_rest {
                    return true;
                }
            }
            idx = after;
        }
    }

    // JWT-like `eyJ<header>.<payload>.<sig>` tokens.
    let mut idx = 0;
    while let Some(pos) = text[idx..].find("eyJ") {
        let abs = idx + pos;
        if is_token_boundary_before(text, abs) {
            let candidate = text[abs..]
                .split(|ch: char| ch.is_whitespace() || matches!(ch, '"' | '\'' | ',' | ';' | ')' | ']' | '}'))
                .next()
                .unwrap_or("");
            let mut parts = candidate.split('.');
            if let (Some(h), Some(p), Some(s)) = (parts.next(), parts.next(), parts.next()) {
                let b64 = |part: &str| {
                    !part.is_empty() && part.chars().all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-'))
                };
                if h.len() >= 8 && p.len() >= 8 && b64(h) && b64(p) && (s.is_empty() || b64(s)) {
                    return true;
                }
            }
        }
        idx = abs + 3;
    }

    // Key-value assignments for `api_key` / `secret` / `password` / `token` / `authorization`.
    // Reject `=` assignments unconditionally, reject JSON/quoted values unconditionally, reject
    // `Authorization: <scheme> <cred>` headers, and reject unquoted `key: value` when the value
    // looks credential-like — WITHOUT rejecting normal engineering prose such as
    // `"password: hashed with argon2id"` or `"token: expired sessions return 401"`.
    let secret_keys = [
        "authorization",
        "cf4_member",
        "cf4_pass",
        "api_key",
        "api-key",
        "apikey",
        "client_secret",
        "client-secret",
        "secret_key",
        "secret-key",
        "secret",
        "password",
        "passwd",
        "private_key",
        "private-key",
        "access_key",
        "access-key",
        "access_token",
        "access-token",
        "refresh_token",
        "refresh-token",
        "auth_token",
        "auth-token",
        "token",
    ];
    for key in secret_keys {
        let mut pos_scan = 0;
        while let Some(pos) = lower[pos_scan..].find(key) {
            let abs = pos_scan + pos;
            let after_key = abs + key.len();
            if is_token_boundary_before(&lower, abs) {
                let key_quoted = text[..abs].ends_with(['"', '\'']) && text[after_key..].starts_with(['"', '\'']);
                let rest_orig = text[after_key..].trim_start_matches(['"', '\'']).trim_start();
                if let Some(after_eq) = rest_orig.strip_prefix('=') {
                    let val = after_eq.trim_start().trim_start_matches(['"', '\'']);
                    if val.chars().next().is_some_and(|ch| !ch.is_whitespace() && !matches!(ch, ',' | '}' | ']')) {
                        return true;
                    }
                } else if let Some(after_colon) = rest_orig.strip_prefix(':') {
                    let raw_after = after_colon.trim_start();
                    let val_quoted = raw_after.starts_with(['"', '\'']);
                    if key_quoted || val_quoted {
                        let val = raw_after.trim_start_matches(['"', '\'']);
                        if val
                            .chars()
                            .next()
                            .is_some_and(|ch| !ch.is_whitespace() && !matches!(ch, '"' | '\'' | ',' | '}' | ']'))
                        {
                            return true;
                        }
                    } else if unquoted_colon_value_looks_secret(key, raw_after) {
                        return true;
                    }
                }
            }
            pos_scan = after_key;
        }
    }

    false
}

/// Evaluates an unquoted `key: <value>` clause to distinguish pasted credentials from normal
/// engineering prose (e.g. `"password: hashed with argon2id"` or
/// `"token: expired sessions return 401"`).
fn unquoted_colon_value_looks_secret(key: &str, raw_after_colon: &str) -> bool {
    let clause = raw_after_colon.split(['\n', '\r', ';', ',', '}', ']']).next().unwrap_or("").trim();
    if clause.is_empty() {
        return false;
    }
    let tokens: Vec<&str> = clause.split_whitespace().collect();
    let Some(raw_first) = tokens.first().copied() else {
        return false;
    };
    let first = raw_first.trim_matches(|ch: char| matches!(ch, '"' | '\'' | ',' | ';' | ')' | ']' | '}'));
    if first.is_empty() {
        return false;
    }

    if key == "authorization" {
        let scheme = first.to_ascii_lowercase();
        let auth_schemes = ["bearer", "basic", "token", "digest", "apikey", "aws4-hmac-sha256"];
        if tokens.len() >= 2 && auth_schemes.contains(&scheme.as_str()) {
            let second = tokens[1].trim_matches(|ch: char| matches!(ch, '"' | '\'' | ',' | ';' | ')' | ']' | '}'));
            if !second.is_empty() {
                return true;
            }
        }
        return tokens.len() == 1 && looks_like_credential_token(first, true);
    }

    looks_like_credential_token(first, tokens.len() == 1)
}

fn looks_like_credential_token(tok: &str, sole_token: bool) -> bool {
    let has_lower = tok.bytes().any(|b| b.is_ascii_lowercase());
    let has_upper = tok.bytes().any(|b| b.is_ascii_uppercase());
    let has_internal_upper = tok.bytes().skip(1).any(|b| b.is_ascii_uppercase());
    let has_digit = tok.bytes().any(|b| b.is_ascii_digit());
    let has_non_underscore_punct =
        tok.bytes().any(|b| matches!(b, b'!' | b'@' | b'#' | b'$' | b'%' | b'^' | b'&' | b'*' | b'+' | b'=' | b'/'));
    let has_underscore = tok.bytes().any(|b| b == b'_');
    let has_secret_punct = has_non_underscore_punct || has_underscore;

    let classes =
        usize::from(has_lower) + usize::from(has_upper) + usize::from(has_digit) + usize::from(has_secret_punct);

    // 3+ character classes (e.g. `MySecretPassword!`, `Ab3Xy9Zp`, `s3cr3t_val99`).
    if classes >= 3 && tok.len() >= 6 {
        return true;
    }
    // Mixed letters + digits (e.g. `hunter2`, `s3cr3t`, `deadbeef1234`, `abc12345`).
    if has_digit && (has_lower || has_upper) && (tok.len() >= 6 || sole_token) {
        return true;
    }
    // Non-prose secret punctuation (e.g. `p@ssword`, `abc+def/ghi==`) or sole underscore token.
    if has_non_underscore_punct && tok.len() >= 6 {
        return true;
    }
    if has_underscore && sole_token && tok.len() >= 6 {
        return true;
    }
    // Single-token unquoted secret value right after `password:` / `token:` / `api_key:` / `secret:`.
    if sole_token && (tok.len() >= 12 || (has_internal_upper && has_lower && tok.len() >= 6)) {
        return true;
    }
    false
}

fn looks_like_quota_or_diagnostics(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let direct_markers = [
        "insufficient_quota",
        "cf4_socket=",
        "rate_limit_exceeded",
        "rate limit exceeded",
        "http 429",
        "http/1.1 429",
        "http/2 429",
        "status 429",
        "status: 429",
        "status=429",
        "error 429",
        "429 too many requests",
        "you exceeded your current quota",
        "quota reached; resets in",
        "quota reached",
        "quota exceeded",
        "usage limit reached",
        "credit balance is too low",
        "out of credit",
        "billing hard limit",
        "x-ratelimit-",
        "retry-after:",
        "resets in about ",
    ];
    if direct_markers.iter().any(|marker| lower.contains(marker)) {
        return true;
    }
    if lower.contains("limit reached")
        && (lower.contains("quota") || lower.contains("credit") || lower.contains("resets"))
    {
        return true;
    }
    false
}

/// Validates kind-specific enum invariants (`attempt` iff `Attempt`, `verdict` iff `Verification`).
fn validate_kind_fields(
    kind: MemoryKind,
    attempt: Option<MemoryAttempt>,
    verdict: Option<MemoryVerdict>,
) -> Result<(), BoardError> {
    match kind {
        MemoryKind::Attempt => {
            if attempt.is_none() {
                return refused("attempt memory records require an explicit `attempt` status");
            }
            if verdict.is_some() {
                return refused("`verdict` is only allowed on `verification` memory records");
            }
        }
        MemoryKind::Verification => {
            if verdict.is_none() {
                return refused("verification memory records require an explicit `verdict`");
            }
            if attempt.is_some() {
                return refused("`attempt` is only allowed on `attempt` memory records");
            }
        }
        MemoryKind::Decision | MemoryKind::Finding => {
            if attempt.is_some() {
                return refused("`attempt` is only allowed on `attempt` memory records");
            }
            if verdict.is_some() {
                return refused("`verdict` is only allowed on `verification` memory records");
            }
        }
    }
    Ok(())
}

/// Maps a persisted [`MemoryRecord`] to its wire [`MemoryRecordView`], always keeping
/// `freshness == MemoryFreshness::Unknown`.
pub fn memory_record_view(rec: &MemoryRecord) -> MemoryRecordView {
    MemoryRecordView {
        handle: memory_label(rec.seq),
        author: rec.author_name.clone(),
        author_role: rec.author_role.clone(),
        created_at_ms: rec.created_at_ms,
        origin: rec.origin,
        scope: rec.scope,
        source_task_id: rec.source_task_id.map(task_label),
        source_removed: rec.scope == MemoryScope::Task && rec.source_task_id.is_none(),
        source_cancelled: rec.source_task_cancelled,
        kind: rec.kind,
        topic: rec.topic,
        summary: rec.summary.clone(),
        limitation: rec.limitation,
        basis: rec.basis,
        task_outcome: rec.task_outcome,
        attempt: rec.attempt,
        verdict: rec.verdict,
        supersedes: rec.supersedes_seq.map(memory_label),
        superseded_by: rec.superseded_by_seq.map(memory_label),
        superseded_by_author: rec.superseded_by_author.clone(),
        superseded_by_role: rec.superseded_by_role.clone(),
        withdrawn_at_ms: rec.withdrawn_at_ms,
        withdrawn_by_name: rec.withdrawn_by_name.clone(),
        withdrawn_by_role: rec.withdrawn_by_role.clone(),
        freshness: MemoryFreshness::Unknown,
    }
}

/// Masked acknowledgment handle returned to `--blind` callers on fresh `memory_save` (and any
/// `op_id` receipt replay of that save) so blind tasks cannot infer project-wide `MAX(seq)+1`
/// while the underlying row still stores its real sequential `M-<n>` handle for non-blind search.
pub const BLIND_MEMORY_HANDLE: &str = "M-blind";

/// Non-sensitive acknowledgment built from a saved [`MemoryRecord`] — NEVER includes `summary`.
fn saved_ack(rec: &MemoryRecord) -> MemorySavedAck {
    MemorySavedAck {
        handle: memory_label(rec.seq),
        origin: rec.origin,
        scope: rec.scope,
        kind: rec.kind,
        topic: rec.topic,
        source_task_id: rec.source_task_id.map(task_label),
        supersedes: rec.supersedes_seq.map(memory_label),
    }
}

/// Author snapshot captured immutably at write time.
fn author_snapshot(caller: &Caller) -> (Option<i64>, String, String) {
    match caller {
        Caller::Person => (None, PERSON.to_owned(), "person".to_owned()),
        Caller::Member(member) => (Some(member.id), member.name.clone(), member.role.effective().word().to_owned()),
    }
}

impl Board {
    /// Returns the caller's own blind task if `caller` is a task-taking member bound to (or
    /// holding) an explicitly blind task (`tasks.blind == Some(true)`).
    ///
    /// Fail-closed during terminal teardown: when `member.scope == Some(scoped_id)`, treats the
    /// caller as blind whenever `ledger.task(scoped_id)` exists in the same project with
    /// `blind == Some(true)`, even after `task.state` leaves `in_hand` (`Done`/`Finished`/`Cancelled`).
    pub fn blind_caller_task(&self, caller: &Caller) -> Result<Option<Task>, BoardError> {
        let Caller::Member(member) = caller else {
            return Ok(None);
        };
        let Some(live) = self.ledger.member(member.id)? else {
            return Ok(None);
        };
        if !live.role.takes_tasks() {
            return Ok(None);
        }
        if let Some(scoped_id) = member.scope {
            let task =
                self.ledger.task(scoped_id)?.filter(|t| t.project_id == live.project_id && t.blind == Some(true));
            return Ok(task);
        }
        let open = self.ledger.open_tasks_of(live.id)?;
        Ok(open.into_iter().find(|t| t.project_id == live.project_id && t.blind == Some(true)))
    }

    /// Returns `true` when `caller` is currently executing a persisted blind task (`tasks.blind == Some(true)`).
    pub fn is_blind_caller(&self, caller: &Caller) -> Result<bool, BoardError> {
        Ok(self.blind_caller_task(caller)?.is_some())
    }

    /// Returns `true` when `caller` must be denied CF4 Memory reads (`B2` / `m-4627`):
    /// - Any task-taking caller on a blind task (`tasks.blind == Some(true)`),
    /// - Any task-taking caller on an unclassified pre-upgrade task (`tasks.blind.is_none()`),
    /// - Any task-taking caller that does not currently hold a live classified open task.
    ///
    /// Standing seats (`Chief`, `Lead`, `Counsel`) and `Caller::Person` return `false`.
    pub fn memory_reads_blocked(&self, caller: &Caller) -> Result<bool, BoardError> {
        let Caller::Member(member) = caller else {
            return Ok(false);
        };
        let Some(live) = self.ledger.member(member.id)? else {
            return Ok(true);
        };
        if !live.role.takes_tasks() {
            return Ok(false);
        }
        if let Some(scoped_id) = member.scope {
            let Some(task) = self
                .ledger
                .task(scoped_id)?
                .filter(|t| t.project_id == live.project_id && t.assignee == Some(live.id) && in_hand(t.state))
            else {
                return Ok(true);
            };
            return Ok(task.blind != Some(false));
        }
        let open = self.ledger.open_tasks_of(live.id)?;
        if open.is_empty() {
            return Ok(true);
        }
        Ok(open.iter().any(|t| t.blind != Some(false)))
    }

    /// Builds a strictly neutral projection of a blind task for its own blind assignee:
    /// preserves ONLY neutral identity & criteria (`id`, `title`, `brief`, `state`, own `assignee`,
    /// `changed_at_ms`, `blind: true`) and strips ALL verdict-bearing, relational, refusal,
    /// `checks`, `needs`, `continue_from`, `result`, `checked`, and `outcome` fields.
    pub fn blind_task_view(&self, task: &Task) -> Result<TaskView, BoardError> {
        let (assignee, assignee_role) = match task.assignee {
            Some(id) => match self.ledger.member(id)? {
                Some(member) => (Some(member.name), Some(member.role.effective())),
                None => (Some(format!("member-{id}")), None),
            },
            None => (None, None),
        };
        Ok(TaskView {
            id: task_label(task.id),
            title: task.title.clone(),
            brief: task.brief.clone(),
            state: task.state,
            assignee,
            result: None,
            changed_at_ms: task.changed_at_ms,
            checked: None,
            routed: None,
            assignee_role,
            parent_feature_id: None,
            needs: None,
            continue_from: None,
            slot_wait: None,
            answer_queued: false,
            refusal: None,
            cancelled_needs: Vec::new(),
            owner: None,
            caller_owns: false,
            outcome: None,
            outcome_needs: Vec::new(),
            checks: Vec::new(),
            blind: true,
        })
    }

    /// Builds a strictly safe `BoardView` projection for a blind caller: contains ONLY the
    /// project header and the blind caller's own neutral [`Board::blind_task_view`], hiding all
    /// other tasks, members, results, verdicts, check links, approvals, and host-wide activity
    /// counter (`change: 0`, `T-1639` #7).
    pub fn blind_board_view(
        &self,
        project: &Project,
        caller: &Caller,
        own_task: &Task,
    ) -> Result<BoardView, BoardError> {
        Ok(BoardView {
            project: Self::project_view(project, caller),
            members: Vec::new(),
            tasks: vec![self.blind_task_view(own_task)?],
            unread_for_you: 0,
            change: 0,
            pending_approvals: None,
        })
    }

    /// Caller-aware single-task projection for Wave 1B host enforcement:
    /// - Blind callers may ONLY inspect their own blind task and receive [`Board::blind_task_view`];
    ///   any other task ID is refused with `BoardError::NotAllowed`.
    /// - Non-blind non-coordinator members do not receive `checks` links (kept coordinator/person-only).
    /// - Person and coordinators receive the full [`Board::task_view_for_party`].
    pub fn task_view_for_caller(
        &self,
        caller: &Caller,
        project: &Project,
        task: &Task,
    ) -> Result<TaskView, BoardError> {
        if task.project_id != project.id {
            return Err(BoardError::NotFound(format!("{} is not on this board", task_label(task.id))));
        }
        if let Some(own) = self.blind_caller_task(caller)? {
            if task.id != own.id {
                return Err(BoardError::NotAllowed("a blind task may only inspect its own task".to_owned()));
            }
            return self.blind_task_view(&own);
        }
        let mut view = self.task_view_for_party(task, caller.party())?;
        if matches!(caller, Caller::Member(m) if !m.role.coordinates()) {
            view.checks.clear();
        }
        Ok(view)
    }

    /// Revalidates an authenticated member caller against the live ledger row (`project_id`, not
    /// `left`, not `stopped`).
    fn revalidate_active_member(&self, member: &Member, project: &Project) -> Result<Member, BoardError> {
        let Some(mut live) = self.ledger.member(member.id)? else {
            return Err(BoardError::NotAllowed("this team member is no longer on this board".to_owned()));
        };
        if live.project_id != project.id || live.left {
            return Err(BoardError::NotAllowed("this team member is not active on this project".to_owned()));
        }
        if live.stopped {
            return Err(BoardError::NotAllowed("this team member is stopped".to_owned()));
        }
        live.scope = member.scope;
        Ok(live)
    }

    /// Returns `true` when `task_id` belongs to one of `lead`'s own open (`in_hand`) or `Reopened`
    /// features in `project`. Checks `parent_feature_id` FIRST so subtasks under a reassigned or
    /// closed feature never leak back to the previous Lead via historical `given_by`.
    fn task_in_lead_open_feature(&self, lead: &Member, project: &Project, task_id: i64) -> Result<bool, BoardError> {
        let Some(task) = self.ledger.task(task_id)?.filter(|t| t.project_id == project.id) else {
            return Ok(false);
        };
        let is_lead_open_feature = |t: &Task| {
            t.project_id == project.id
                && t.assignee == Some(lead.id)
                && (in_hand(t.state) || t.state == TaskState::Reopened)
        };
        if let Some(parent_id) = task.parent_feature_id {
            return Ok(self.ledger.task(parent_id)?.is_some_and(|parent| is_lead_open_feature(&parent)));
        }
        Ok(is_lead_open_feature(&task))
    }

    /// Checks whether a Lead has save authority over `task_id` in `project`.
    fn lead_can_save_for_task(&self, lead: &Member, project: &Project, task_id: i64) -> Result<bool, BoardError> {
        if self.task_in_lead_open_feature(lead, project, task_id)? {
            return Ok(true);
        }
        let Some(task) = self.ledger.task(task_id)?.filter(|t| t.project_id == project.id) else {
            return Ok(false);
        };
        Ok(task.parent_feature_id.is_none() && self.owner_of(&task).is_ok_and(|owner| owner == Party::Member(lead.id)))
    }

    /// Resolves `(scope, source_task_id)` for [`Board::memory_save`] according to locked `B1`
    /// publisher permissions, returning content-free errors for foreign/inaccessible task IDs.
    fn resolve_save_scope(
        &self,
        caller: &Caller,
        project: &Project,
        requested_task_id: Option<i64>,
    ) -> Result<(MemoryScope, Option<i64>), BoardError> {
        match caller {
            Caller::Person => match requested_task_id {
                None => Ok((MemoryScope::Project, None)),
                Some(tid) => {
                    if self.ledger.task(tid)?.is_some_and(|t| t.project_id == project.id) {
                        Ok((MemoryScope::Task, Some(tid)))
                    } else {
                        refused("the specified task is not available on this board")
                    }
                }
            },
            Caller::Member(member) => {
                if member.role.is_counsel() {
                    return Err(BoardError::NotAllowed("Counsel cannot publish to project memory".to_owned()));
                }
                if member.standing() && member.role == MemberRole::Chief {
                    return match requested_task_id {
                        None => Ok((MemoryScope::Project, None)),
                        Some(tid) => {
                            if self.ledger.task(tid)?.is_some_and(|t| t.project_id == project.id) {
                                Ok((MemoryScope::Task, Some(tid)))
                            } else {
                                refused("the specified task is not available on this board")
                            }
                        }
                    };
                }
                if member.standing() && member.role == MemberRole::Lead {
                    return match requested_task_id {
                        None => {
                            let mut held = self.ledger.open_tasks_of(member.id)?;
                            held.extend(self.ledger.reopened_of(member.id)?);
                            held.sort_by_key(|t| t.id);
                            held.dedup_by_key(|t| t.id);
                            match held.as_slice() {
                                [sole] => Ok((MemoryScope::Task, Some(sole.id))),
                                [] => refused(
                                    "a lead saves memory against its feature or one of its tasks; you hold no open \
                                     feature",
                                ),
                                _ => refused(
                                    "you hold multiple open features; specify task_id explicitly when saving memory",
                                ),
                            }
                        }
                        Some(tid) => {
                            if self.lead_can_save_for_task(member, project, tid)? {
                                Ok((MemoryScope::Task, Some(tid)))
                            } else {
                                refused("you may only save memory for your own feature or a task under it")
                            }
                        }
                    };
                }
                if member.role.takes_tasks() {
                    let scoped_id = match member.scope {
                        Some(scoped) => {
                            let ok = self.ledger.task(scoped)?.is_some_and(|t| {
                                t.project_id == project.id && t.assignee == Some(member.id) && in_hand(t.state)
                            });
                            if !ok {
                                return refused("you may only save memory for your current open task");
                            }
                            if let Some(named) = requested_task_id {
                                if named != scoped {
                                    return refused("you may only save memory for your current open task");
                                }
                            }
                            scoped
                        }
                        None => {
                            let open = self.ledger.open_tasks_of(member.id)?;
                            match requested_task_id {
                                Some(named) => {
                                    if open.iter().any(|t| t.id == named && t.project_id == project.id) {
                                        named
                                    } else {
                                        return refused("you may only save memory for your current open task");
                                    }
                                }
                                None => match open.as_slice() {
                                    [sole] if sole.project_id == project.id => sole.id,
                                    [] => return refused("you hold no open task to save memory for"),
                                    _ => return refused("specify task_id for your current open task"),
                                },
                            }
                        }
                    };
                    return Ok((MemoryScope::Task, Some(scoped_id)));
                }
                Err(BoardError::NotAllowed("this team member may not publish to project memory".to_owned()))
            }
        }
    }

    /// Pre-lookup eligibility gate for memory maintenance (`m-5044` steps 1–2): hard-refuses
    /// `Counsel`, `--blind` tasks, and unclassified/unscoped taking callers BEFORE reading any
    /// memory row or parsing any handle (zero existence oracle).
    fn require_memory_maintenance_eligible(&self, caller: &Caller) -> Result<(), BoardError> {
        if matches!(caller, Caller::Member(m) if m.role.is_counsel()) {
            return Err(BoardError::NotAllowed("Counsel cannot supersede or withdraw project memory".to_owned()));
        }
        if self.is_blind_caller(caller)? {
            return Err(BoardError::NotAllowed("blind tasks cannot supersede or withdraw project memory".to_owned()));
        }
        if matches!(caller, Caller::Member(m) if m.role.takes_tasks()) && self.memory_reads_blocked(caller)? {
            return Err(BoardError::NotAllowed(
                "project memory maintenance is unavailable for unclassified or unscoped tasks; start a fresh task"
                    .to_owned(),
            ));
        }
        Ok(())
    }

    /// Resolves a taking contributor's single currently scoped open task in `project`, or `None`
    /// when not holding a matching open task.
    fn taking_caller_current_task_id(
        &self,
        member: &Member,
        project: &Project,
        resolved_task_id: Option<i64>,
    ) -> Result<Option<i64>, BoardError> {
        if let Some(scoped) = member.scope {
            if let Some(resolved) = resolved_task_id {
                if resolved != scoped {
                    return Ok(None);
                }
            }
            let ok = self
                .ledger
                .task(scoped)?
                .is_some_and(|t| t.project_id == project.id && t.assignee == Some(member.id) && in_hand(t.state));
            return Ok(ok.then_some(scoped));
        }
        let open: Vec<Task> =
            self.ledger.open_tasks_of(member.id)?.into_iter().filter(|t| t.project_id == project.id).collect();
        match resolved_task_id {
            Some(resolved) => Ok(open.iter().any(|t| t.id == resolved).then_some(resolved)),
            None => match open.as_slice() {
                [sole] => Ok(Some(sole.id)),
                _ => Ok(None),
            },
        }
    }

    /// Unified `[OE-11]` (`m-5044`) authorization and state-conflict helper enforced identically
    /// for BOTH supersession (`memory_save`, `task_finish`, `task_check`) AND withdrawal
    /// (`memory_withdraw`). Returns the target row's internal `project_memory.id`.
    ///
    /// Uses a uniform content-free `Refused` whenever the target is invalid, absent, cross-project,
    /// or outside the caller's authority, revealing "already superseded" / "already withdrawn" ONLY
    /// AFTER authorization succeeds.
    fn authorize_memory_maintenance(
        &self,
        caller: &Caller,
        project: &Project,
        resolved_task_id: Option<i64>,
        target_seq: i64,
        op: MemoryMaintenanceOp,
    ) -> Result<i64, BoardError> {
        // 1–2. Counsel, `--blind`, and unclassified/unscoped taking callers refused BEFORE any read.
        self.require_memory_maintenance_eligible(caller)?;

        // 3. Uniform content-free refusal for invalid/missing/cross-project/unauthorized targets.
        let denied = || match op {
            MemoryMaintenanceOp::Supersede => refused("cannot supersede the specified memory record"),
            MemoryMaintenanceOp::Withdraw => refused("cannot withdraw the specified memory record"),
        };
        if target_seq <= 0 {
            return denied();
        }
        let Some(target) = self.ledger.memory_get_by_seq(project.id, target_seq)? else {
            return denied();
        };

        // 4. Locked `m-5044` permission matrix.
        let authorized = match caller {
            Caller::Person => true,
            Caller::Member(member) if member.standing() && member.role == MemberRole::Chief => {
                target.author_id.is_some() && !target.author_role.eq_ignore_ascii_case("person")
            }
            Caller::Member(member) if member.standing() && member.role == MemberRole::Lead => {
                if target.scope != MemoryScope::Task {
                    false
                } else if let Some(tid) = target.source_task_id {
                    let is_own = target.author_id == Some(member.id);
                    let is_taking_contrib = target.author_id.is_some()
                        && MemberRole::from_stored_word(&target.author_role).is_some_and(MemberRole::takes_tasks);
                    (is_own || is_taking_contrib) && self.task_in_lead_open_feature(member, project, tid)?
                } else {
                    false
                }
            }
            Caller::Member(member) if member.role.takes_tasks() => {
                let current_task_id = self.taking_caller_current_task_id(member, project, resolved_task_id)?;
                target.author_id == Some(member.id)
                    && target.scope == MemoryScope::Task
                    && target.source_task_id.is_some()
                    && current_task_id.is_some()
                    && target.source_task_id == current_task_id
            }
            Caller::Member(_) => false,
        };
        if !authorized {
            return denied();
        }

        // 5. State conflict rejection (ONLY after authorization succeeds).
        if target.superseded_by_seq.is_some() {
            return refused("this memory record has already been superseded");
        }
        if target.withdrawn_at_ms.is_some() {
            return refused("this memory record has already been withdrawn");
        }
        Ok(target.id)
    }

    /// Saves one explicit project-scoped CF4 Memory entry (`BoardCall::MemorySave`), returning a
    /// non-sensitive [`MemorySavedAck`] (NEVER containing `summary`).
    pub fn memory_save(
        &self,
        caller: &Caller,
        project: &Project,
        input: &MemorySaveInput<'_>,
    ) -> Result<MemorySavedAck, BoardError> {
        if project.archived {
            return refused("this project is archived: memory cannot be saved while a project is archived");
        }
        // Counsel is hard-refused immediately before touching any record or summary.
        if matches!(caller, Caller::Member(m) if m.role.is_counsel()) {
            return Err(BoardError::NotAllowed("Counsel cannot publish to project memory".to_owned()));
        }
        if input.supersedes_seq.is_some() && self.is_blind_caller(caller)? {
            return Err(BoardError::NotAllowed("blind tasks cannot supersede or withdraw project memory".to_owned()));
        }
        validate_kind_fields(input.kind, input.attempt, input.verdict)?;
        let summary = input.summary.map(validate_memory_summary).transpose()?;
        let basis = input.basis.unwrap_or_default();
        let limitation = input.limitation.unwrap_or_default();

        self.ledger.atomic(|| {
            // Re-read project archived status & live member inside the write transaction.
            let live_project = self
                .ledger
                .project(project.id)?
                .ok_or_else(|| BoardError::NotFound("this project is no longer on this board".to_owned()))?;
            if live_project.archived {
                return refused("this project is archived: memory cannot be saved while a project is archived");
            }
            let live_caller = match caller {
                Caller::Person => Caller::Person,
                Caller::Member(m) => Caller::Member(self.revalidate_active_member(m, &live_project)?),
            };
            if input.supersedes_seq.is_some() {
                self.require_memory_maintenance_eligible(&live_caller)?;
            }
            let (scope, source_task_id) = self.resolve_save_scope(&live_caller, &live_project, input.task_id)?;
            let supersedes_id = match input.supersedes_seq {
                Some(seq) => Some(self.authorize_memory_maintenance(
                    &live_caller,
                    &live_project,
                    source_task_id,
                    seq,
                    MemoryMaintenanceOp::Supersede,
                )?),
                None => None,
            };
            let (author_id, author_name, author_role) = author_snapshot(&live_caller);
            let record = self
                .ledger
                .memory_add(&NewMemoryRecord {
                    project_id: live_project.id,
                    author_id,
                    author_name: &author_name,
                    author_role: &author_role,
                    created_at_ms: self.now(),
                    origin: MemoryOrigin::Save,
                    scope,
                    source_task_id,
                    kind: input.kind,
                    topic: input.topic,
                    summary: summary.as_deref(),
                    limitation,
                    basis,
                    task_outcome: None,
                    attempt: input.attempt,
                    verdict: input.verdict,
                    supersedes_id,
                })
                .map_err(|err| map_memory_ledger_err(err, "cannot save memory referencing another project"))?;
            let mut ack = saved_ack(&record);
            if self.is_blind_caller(&live_caller)? {
                ack.handle = BLIND_MEMORY_HANDLE.to_owned();
            }
            Ok(ack)
        })
    }

    /// Explicitly withdraws one project-scoped CF4 Memory entry (`BoardCall::MemoryWithdraw`,
    /// `[OE-11]`), hiding it from default search while preserving immutable original author and
    /// modifier identity in `--history`. Returns a non-sensitive [`MemoryWithdrawnAck`] (NEVER
    /// containing `summary`).
    pub fn memory_withdraw(
        &self,
        caller: &Caller,
        project: &Project,
        handle_seq: i64,
    ) -> Result<MemoryWithdrawnAck, BoardError> {
        if project.archived {
            return refused("this project is archived: memory cannot be withdrawn while a project is archived");
        }
        if matches!(caller, Caller::Member(m) if m.role.is_counsel()) {
            return Err(BoardError::NotAllowed("Counsel cannot supersede or withdraw project memory".to_owned()));
        }
        self.ledger.atomic(|| {
            let live_project = self
                .ledger
                .project(project.id)?
                .ok_or_else(|| BoardError::NotFound("this project is no longer on this board".to_owned()))?;
            if live_project.archived {
                return refused("this project is archived: memory cannot be withdrawn while a project is archived");
            }
            let live_caller = match caller {
                Caller::Person => Caller::Person,
                Caller::Member(m) => Caller::Member(self.revalidate_active_member(m, &live_project)?),
            };
            let target_id = self.authorize_memory_maintenance(
                &live_caller,
                &live_project,
                None,
                handle_seq,
                MemoryMaintenanceOp::Withdraw,
            )?;
            let (_, actor_name, actor_role) = author_snapshot(&live_caller);
            let now = self.now();
            let record = self
                .ledger
                .memory_withdraw(live_project.id, target_id, now, &actor_name, &actor_role)
                .map_err(|err| map_memory_ledger_err(err, "cannot withdraw the specified memory record"))?;
            Ok(MemoryWithdrawnAck {
                handle: memory_label(record.seq),
                withdrawn_at_ms: record.withdrawn_at_ms.unwrap_or(now),
                withdrawn_by_name: record.withdrawn_by_name.unwrap_or(actor_name),
                withdrawn_by_role: record.withdrawn_by_role.unwrap_or(actor_role),
            })
        })
    }

    /// Validates an optional [`MemoryContribution`] attached to `task_finish` or `task_check`
    /// completely BEFORE any task state is mutated.
    pub(super) fn prepare_task_memory_contribution(
        &self,
        caller: &Caller,
        project_id: i64,
        source_task_id: i64,
        origin: MemoryOrigin,
        contrib: &MemoryContribution,
    ) -> Result<PreparedTaskMemory, BoardError> {
        if matches!(caller, Caller::Member(m) if m.role.is_counsel()) {
            return Err(BoardError::NotAllowed("Counsel cannot publish to project memory".to_owned()));
        }
        let project = self
            .ledger
            .project(project_id)?
            .ok_or_else(|| BoardError::NotFound("this project is no longer on this board".to_owned()))?;
        if project.archived {
            return refused("this project is archived: memory cannot be saved while a project is archived");
        }
        let live_caller = match caller {
            Caller::Person => Caller::Person,
            Caller::Member(m) => {
                let live = self.revalidate_active_member(m, &project)?;
                if live.role.is_counsel() {
                    return Err(BoardError::NotAllowed("Counsel cannot publish to project memory".to_owned()));
                }
                Caller::Member(live)
            }
        };
        if contrib.supersedes.is_some() {
            self.require_memory_maintenance_eligible(&live_caller)?;
        }
        validate_kind_fields(contrib.kind, contrib.attempt, contrib.verdict)?;
        let summary = contrib.summary.as_deref().map(validate_memory_summary).transpose()?;
        let supersedes_id = match contrib.supersedes.as_deref() {
            Some(raw) => {
                let seq = parse_memory_label(raw)
                    .ok_or_else(|| BoardError::Refused("invalid memory handle; expected M-<n>".to_owned()))?;
                Some(self.authorize_memory_maintenance(
                    &live_caller,
                    &project,
                    Some(source_task_id),
                    seq,
                    MemoryMaintenanceOp::Supersede,
                )?)
            }
            None => None,
        };
        let (author_id, author_name, author_role) = author_snapshot(&live_caller);
        Ok(PreparedTaskMemory {
            project_id: project.id,
            author_id,
            author_name,
            author_role,
            origin,
            kind: contrib.kind,
            topic: contrib.topic,
            summary,
            limitation: contrib.limitation.unwrap_or_default(),
            basis: contrib.basis.unwrap_or_default(),
            attempt: contrib.attempt,
            verdict: contrib.verdict,
            supersedes_id,
        })
    }

    /// Persists a pre-validated [`PreparedTaskMemory`] row inside the caller's already-open
    /// `ledger.atomic(...)` transaction for `task_finish` or `task_check`.
    pub(super) fn persist_prepared_memory(
        &self,
        prepared: &PreparedTaskMemory,
        source_task_id: i64,
        task_outcome: TaskOutcome,
        now_ms: u64,
    ) -> Result<MemoryRecord, BoardError> {
        self.ledger
            .memory_add(&NewMemoryRecord {
                project_id: prepared.project_id,
                author_id: prepared.author_id,
                author_name: &prepared.author_name,
                author_role: &prepared.author_role,
                created_at_ms: now_ms,
                origin: prepared.origin,
                scope: MemoryScope::Task,
                source_task_id: Some(source_task_id),
                kind: prepared.kind,
                topic: prepared.topic,
                summary: prepared.summary.as_deref(),
                limitation: prepared.limitation,
                basis: prepared.basis,
                task_outcome: Some(task_outcome),
                attempt: prepared.attempt,
                verdict: prepared.verdict,
                supersedes_id: prepared.supersedes_id,
            })
            .map_err(|err| map_memory_ledger_err(err, "cannot save memory referencing another project"))
    }

    /// Pre-authorized project-local search over CF4 Memory (`m-4627`).
    ///
    /// Executes inside ONE consistent read-only SQLite snapshot (`Ledger::read_snapshot`) so
    /// project resolution, archive gate, active member revalidation, blind/unclassified check,
    /// task/feature context, and `memory_list_project` observe an atomic point-in-time view without
    /// acquiring a write lock. Only rows belonging strictly to `project.id` are ever loaded or
    /// ranked (zero cross-project vocabulary or corpus statistics).
    pub fn memory_search(
        &self,
        caller: &Caller,
        project: &Project,
        query: &MemorySearchQuery<'_>,
    ) -> Result<MemorySearchResult, BoardError> {
        self.ledger.read_snapshot(|| self.memory_search_in_snapshot(caller, project, query))
    }

    fn memory_search_in_snapshot(
        &self,
        caller: &Caller,
        project: &Project,
        query: &MemorySearchQuery<'_>,
    ) -> Result<MemorySearchResult, BoardError> {
        // 1. Pre-search authorization gate (BEFORE any candidate read or matcher).
        let live_project = self
            .ledger
            .project(project.id)?
            .ok_or_else(|| BoardError::NotFound("this project is no longer on this board".to_owned()))?;
        if live_project.archived && !matches!(caller, Caller::Person) {
            return Err(BoardError::NotAllowed(
                "this project is archived: only the person may search archived project memory".to_owned(),
            ));
        }
        let live_caller = match caller {
            Caller::Person => Caller::Person,
            Caller::Member(member) => Caller::Member(self.revalidate_active_member(member, &live_project)?),
        };
        if self.memory_reads_blocked(&live_caller)? {
            if self.is_blind_caller(&live_caller)? {
                return Err(BoardError::NotAllowed("blind tasks cannot read project memory".to_owned()));
            }
            return Err(BoardError::NotAllowed(
                "project memory search is unavailable for unclassified or unscoped tasks; start a fresh task"
                    .to_owned(),
            ));
        }

        // 2. Validate query bounds and limit BEFORE reading candidates.
        let (norm_query, terms) = match query.query {
            Some(raw) => {
                if raw.chars().any(|ch| ch.is_control() && !matches!(ch, '\n' | '\r' | '\t')) {
                    return refused("memory search query cannot contain control characters");
                }
                if raw.len() > MEMORY_QUERY_MAX_BYTES {
                    return refused(format!(
                        "memory search query exceeds the {MEMORY_QUERY_MAX_BYTES}-byte UTF-8 limit"
                    ));
                }
                let norm = normalize_search_text(raw);
                let terms = tokenize_query(raw);
                if terms.len() > MEMORY_QUERY_MAX_TERMS {
                    return refused(format!(
                        "memory search query has too many terms (maximum {MEMORY_QUERY_MAX_TERMS})"
                    ));
                }
                (norm, terms)
            }
            None => (String::new(), Vec::new()),
        };
        if let Some(0) = query.limit {
            return refused("memory search limit must be at least 1");
        }
        let limit = usize::try_from(query.limit.unwrap_or(MEMORY_SEARCH_DEFAULT_LIMIT).min(MEMORY_SEARCH_MAX_LIMIT))
            .unwrap_or(MEMORY_SEARCH_DEFAULT_LIMIT as usize);

        // 3. Strict explicit task filter: missing or foreign task IDs yield an empty result
        //    without leaking cross-project existence.
        if let Some(tid) = query.task_id {
            if self.ledger.task(tid)?.is_none_or(|t| t.project_id != live_project.id) {
                return Ok(MemorySearchResult { hits: Vec::new(), total_matched: 0, truncated: false });
            }
        }
        if let Some(seq) = query.handle_seq {
            if seq <= 0 {
                return Ok(MemorySearchResult { hits: Vec::new(), total_matched: 0, truncated: false });
            }
        }

        // 4. Compute authorized same-project task/feature relation context for tie-breaking.
        let direct_task_id = match query.task_id {
            Some(tid) => Some(tid),
            None => match &live_caller {
                Caller::Person => None,
                Caller::Member(m) if m.role.takes_tasks() => self.held_task(m)?.map(|t| t.id),
                Caller::Member(m) if m.standing() && m.role == MemberRole::Lead => {
                    let mut held = self.ledger.open_tasks_of(m.id)?;
                    held.extend(self.ledger.reopened_of(m.id)?);
                    held.sort_by_key(|t| t.id);
                    held.dedup_by_key(|t| t.id);
                    (held.len() == 1).then(|| held[0].id)
                }
                Caller::Member(_) => None,
            },
        };
        let caller_sees_checks =
            matches!(&live_caller, Caller::Person) || matches!(&live_caller, Caller::Member(m) if m.role.coordinates());
        let (direct_feature_id, checked_targets): (Option<i64>, HashSet<i64>) = match direct_task_id {
            Some(tid) => {
                let task = self.ledger.task(tid)?.filter(|t| t.project_id == live_project.id);
                let feature_id = task.as_ref().and_then(|t| t.parent_feature_id).or(Some(tid));
                // Hidden coordinator-only `--checks` links MUST NOT alter non-coordinator
                // (`Worker` / `Counsel`) search ordering (`B2` / T-1500).
                let checks = if caller_sees_checks {
                    self.ledger.task_checks_of(tid)?.into_iter().collect()
                } else {
                    HashSet::new()
                };
                (feature_id, checks)
            }
            None => (None, HashSet::new()),
        };
        let feature_sibling_tasks: HashSet<i64> = match direct_feature_id {
            Some(fid) => self.ledger.tasks_of_feature(live_project.id, fid)?.into_iter().map(|t| t.id).collect(),
            None => HashSet::new(),
        };

        // 5. Load strictly project-local candidates (fast-path direct lookup for exact handle) and
        //    apply strict pre-filters.
        let candidates = match query.handle_seq {
            Some(seq) => self.ledger.memory_get_by_seq(live_project.id, seq)?.into_iter().collect(),
            None => self.ledger.memory_list_project(live_project.id)?,
        };

        #[derive(Debug)]
        struct Scored {
            exact_handle: bool,
            phrase_in_summary: bool,
            all_terms: bool,
            matched_count: usize,
            summary_word_hits: usize,
            summary_hits: usize,
            word_boundary_hits: usize,
            relation_tier: u8,
            record: MemoryRecord,
            matched_terms: Vec<String>,
        }

        let mut scored: Vec<Scored> = Vec::new();
        let mut seen_ids: HashSet<i64> = HashSet::new();

        for rec in candidates {
            if rec.project_id != live_project.id || !seen_ids.insert(rec.id) {
                continue;
            }
            if !query.history
                && (rec.superseded_by_seq.is_some() || rec.source_task_cancelled || rec.withdrawn_at_ms.is_some())
            {
                continue;
            }
            if let Some(seq) = query.handle_seq {
                if rec.seq != seq {
                    continue;
                }
            }
            if let Some(tid) = query.task_id {
                if rec.source_task_id != Some(tid) {
                    continue;
                }
            }
            if let Some(kind) = query.kind {
                if rec.kind != kind {
                    continue;
                }
            }
            if let Some(topic) = query.topic {
                if rec.topic != topic {
                    continue;
                }
            }

            let relation_tier: u8 = if direct_task_id.is_some() && rec.source_task_id == direct_task_id {
                3
            } else if rec.source_task_id.is_some_and(|tid| {
                checked_targets.contains(&tid) || direct_feature_id == Some(tid) || feature_sibling_tasks.contains(&tid)
            }) {
                2
            } else if rec.scope == MemoryScope::Project {
                1
            } else {
                0
            };

            if terms.is_empty() {
                scored.push(Scored {
                    exact_handle: false,
                    phrase_in_summary: false,
                    all_terms: true,
                    matched_count: 0,
                    summary_word_hits: 0,
                    summary_hits: 0,
                    word_boundary_hits: 0,
                    relation_tier,
                    record: rec,
                    matched_terms: Vec::new(),
                });
                continue;
            }

            let handle_lower = memory_label(rec.seq).to_ascii_lowercase();
            let norm_summary = rec.summary.as_deref().map(normalize_search_text);
            let summary_skeleton = norm_summary.as_deref().map(phrase_skeleton);
            let summary_words: HashSet<String> =
                norm_summary.as_deref().map(tokenize_text_words).unwrap_or_default().into_iter().collect();

            let mut meta_tokens: HashSet<String> = HashSet::new();
            meta_tokens.insert(handle_lower.clone());
            meta_tokens.insert(rec.kind.word().to_owned());
            meta_tokens.insert(rec.topic.word().to_owned());
            meta_tokens.insert(rec.basis.word().to_owned());
            meta_tokens.insert(rec.limitation.word().to_owned());
            if rec.limitation == MemoryLimitation::NoneStated {
                meta_tokens.insert("none".to_owned());
                meta_tokens.insert("stated".to_owned());
            }
            if let Some(attempt) = rec.attempt {
                meta_tokens.insert(attempt.word().to_owned());
            }
            if let Some(verdict) = rec.verdict {
                meta_tokens.insert(verdict.word().to_owned());
                if verdict == MemoryVerdict::NotRun {
                    meta_tokens.insert("not".to_owned());
                    meta_tokens.insert("run".to_owned());
                }
            }
            if let Some(outcome) = rec.task_outcome {
                meta_tokens.insert(outcome.word().to_owned());
            }
            if let Some(tid) = rec.source_task_id {
                meta_tokens.insert(task_label(tid).to_ascii_lowercase());
            }
            for word in tokenize_text_words(&normalize_search_text(&rec.author_name)) {
                meta_tokens.insert(word);
            }
            for word in tokenize_text_words(&normalize_search_text(&rec.author_role)) {
                meta_tokens.insert(word);
            }

            let mut matched_terms = Vec::new();
            let mut summary_word_hits = 0usize;
            let mut summary_hits = 0usize;
            let mut word_boundary_hits = 0usize;

            for term in &terms {
                let term_skel = (term.contains('-') || term.contains('_')).then(|| phrase_skeleton(term));
                let in_summary_word = summary_words.contains(term)
                    || term_skel.as_deref().filter(|s| !s.is_empty()).is_some_and(|skel| {
                        summary_skeleton.as_deref().is_some_and(|hay| contains_bounded_substring(hay, skel))
                    });
                let in_summary_sub =
                    in_summary_word || norm_summary.as_deref().is_some_and(|summary| summary.contains(term.as_str()));
                let in_meta =
                    meta_tokens.contains(term) || (term.contains('-') && meta_tokens.contains(&term.replace('-', "_")));

                if in_summary_sub || in_meta {
                    matched_terms.push(term.clone());
                    if in_summary_word {
                        summary_word_hits += 1;
                    }
                    if in_summary_sub {
                        summary_hits += 1;
                    }
                    if in_summary_word || in_meta {
                        word_boundary_hits += 1;
                    }
                }
            }

            if matched_terms.is_empty() {
                continue;
            }

            let exact_handle = terms.len() == 1 && terms[0] == handle_lower;
            let phrase_in_summary =
                norm_summary.as_deref().is_some_and(|summary| contains_phrase(summary, &norm_query));
            let all_terms = matched_terms.len() == terms.len();
            let matched_count = matched_terms.len();

            scored.push(Scored {
                exact_handle,
                phrase_in_summary,
                all_terms,
                matched_count,
                summary_word_hits,
                summary_hits,
                word_boundary_hits,
                relation_tier,
                record: rec,
                matched_terms,
            });
        }

        // 6. Rank deterministically:
        //    (1) exact handle lookup,
        //    (2) full normalized phrase match in summary,
        //    (3) all-term match,
        //    (4) partial-term coverage (`matched_count`) & summary/word-boundary hits,
        //    (5) authorized task/feature relation tier,
        //    (6) recency (`created_at_ms DESC, id DESC`).
        scored.sort_by(|a, b| {
            b.exact_handle
                .cmp(&a.exact_handle)
                .then_with(|| b.phrase_in_summary.cmp(&a.phrase_in_summary))
                .then_with(|| b.all_terms.cmp(&a.all_terms))
                .then_with(|| b.matched_count.cmp(&a.matched_count))
                .then_with(|| b.summary_word_hits.cmp(&a.summary_word_hits))
                .then_with(|| b.summary_hits.cmp(&a.summary_hits))
                .then_with(|| b.word_boundary_hits.cmp(&a.word_boundary_hits))
                .then_with(|| b.relation_tier.cmp(&a.relation_tier))
                .then_with(|| b.record.created_at_ms.cmp(&a.record.created_at_ms))
                .then_with(|| b.record.id.cmp(&a.record.id))
        });

        let total_matched = u32::try_from(scored.len()).unwrap_or(u32::MAX);
        let truncated = scored.len() > limit;
        let hits = scored
            .into_iter()
            .take(limit)
            .map(|item| MemorySearchHit { record: memory_record_view(&item.record), matched_terms: item.matched_terms })
            .collect();

        Ok(MemorySearchResult { hits, total_matched, truncated })
    }
}
