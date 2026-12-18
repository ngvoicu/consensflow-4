//! Release tooling behind `cf-host release make-feed | verify-feed | check-mac-archive` (`UPD-06`).
//!
//! - `make-feed` builds a [`DesktopFeed`] from files on disk (each target pinned by its exact size
//!   and SHA-256), signs it as a [`SignedFeedEnvelope`], checks the result the way the app will,
//!   and writes it.
//! - `verify-feed` checks a feed document as the app would (signature first, then every field), every
//!   target URL against the allowed download prefix, and optionally local files against their pins.
//! - `check-mac-archive` audits a macOS `.app.tar.gz` before it is published: only plain files and
//!   directories under the bundle, no macOS metadata (extended attributes, AppleDouble files,
//!   `.DS_Store`), no setuid/setgid/sticky or world-writable modes, the four programs present and
//!   executable, `Contents/Resources/agent-desktop.manifest.json` matching the bundled
//!   `Contents/MacOS/agent-desktop` SHA-256 (with no stray manifest under `Contents/MacOS/`), and
//!   every Mach-O inside built for the requested architecture with a minimum macOS no newer than
//!   allowed. It reads the archive as a stream and writes nothing.
//!
//! Each subcommand returns a short summary for the caller to print; every flag is checked, and an
//! unknown or repeated one is refused.

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;
use std::str::FromStr;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ring::signature::{Ed25519KeyPair, KeyPair as _};
use sha2::{Digest as _, Sha256};

use crate::desktop_feed::{
    parse_canonical_semver, parse_os_version, sign_feed_envelope, validate_release_download_url,
    verify_feed_envelope_bytes, Channel, DesktopFeed, FeedTarget, FeedTargetKind, MinimumSystem, ProtocolRange,
    DEFAULT_MIN_MACOS, DEFAULT_MIN_WINDOWS, DEFAULT_RELEASE_DOWNLOAD_PREFIX, FEED_KIND, FEED_SCHEMA_VERSION,
    MAX_FEED_BYTES, MAX_NOTES_BYTES,
};
use crate::release::{
    decode_public_key_bytes, TrustedKey, DEFAULT_KEY_ID, DEFAULT_TRUSTED_KEYS, MAX_ARCHIVE_BYTES, MAX_ARCHIVE_ENTRIES,
    MAX_EXPANDED_BYTES,
};

/// What bare `cf-host release` prints. The release workflow greps for `usage: cf-host release`.
pub const RELEASE_USAGE: &str = "usage: cf-host release keygen|sign|make-feed|verify-feed|check-mac-archive ...";

const MAKE_FEED_USAGE: &str = "usage: cf-host release make-feed --channel alpha|stable|canary --version <semver> \
--pub-date <rfc3339> --min-protocol <n> --max-protocol <n> --key <pkcs8> --out <feed.json> \
[--target <name>=<kind>:<file>[:<asset-name>]]... [--notes-file <file>] [--min-macos <ver>] \
[--min-windows <ver>] [--key-id <id>] [--moved-to <https-url>] [--download-prefix <https-url>]";

const VERIFY_FEED_USAGE: &str = "usage: cf-host release verify-feed --feed <feed.json> --channel alpha|stable|canary \
[--pubkey <file-or-base64>] [--key-id <id>] [--download-prefix <https-url>] [--expect-version <semver>] \
[--asset <target-name>=<file>]...";

const CHECK_MAC_ARCHIVE_USAGE: &str = "usage: cf-host release check-mac-archive --archive <app.tar.gz> \
--arch arm64|x64 [--max-minos <ver>] [--bundle-name <name.app>] [--expect-version <semver>]";

/// Mach-O `cputype` of 64-bit ARM (`CPU_TYPE_ARM | CPU_ARCH_ABI64`).
pub const CPU_TYPE_ARM64: u32 = 0x0100_000c;
/// Mach-O `cputype` of x86-64 (`CPU_TYPE_X86 | CPU_ARCH_ABI64`).
pub const CPU_TYPE_X86_64: u32 = 0x0100_0007;

const LC_VERSION_MIN_MACOSX: u32 = 0x24;
const LC_BUILD_VERSION: u32 = 0x32;
const PLATFORM_MACOS: u32 = 1;
const MH_MAGIC: u32 = 0xfeed_face;
const MH_CIGAM: u32 = 0xcefa_edfe;
const MH_MAGIC_64: u32 = 0xfeed_facf;
const MH_CIGAM_64: u32 = 0xcffa_edfe;
const FAT_MAGIC: u32 = 0xcafe_babe;
const FAT_MAGIC_64: u32 = 0xcafe_babf;
/// More slices than this in a `0xcafebabe` file means it is not a universal binary (a Java class
/// file shares the magic, with its class-file version where `nfat_arch` would be).
const MAX_FAT_ARCHES: u32 = 20;

/// The four programs every ConsensFlow 4 bundle carries in `Contents/MacOS`.
const BUNDLE_PROGRAMS: [&str; 4] = ["cf-desktop", "cf-host", "cf4", "agent-desktop"];
/// Index of `agent-desktop` within [`BUNDLE_PROGRAMS`].
const AGENT_DESKTOP_PROGRAM_INDEX: usize = 3;
/// Relative bundle path where the reviewed `agent-desktop` manifest must live (Apple TN2206).
const AGENT_DESKTOP_MANIFEST_REL: &str = "Contents/Resources/agent-desktop.manifest.json";
/// Forbidden non-code manifest path inside `Contents/MacOS/` (Apple TN2206).
const FORBIDDEN_MACOS_MANIFEST_REL: &str = "Contents/MacOS/agent-desktop.manifest.json";
/// Relative bundle path where the Apache-2.0 / third-party license notices must live (§4(a)).
const THIRD_PARTY_NOTICES_REL: &str = "Contents/Resources/THIRD_PARTY_NOTICES.md";
/// Largest `THIRD_PARTY_NOTICES.md` read by `check-mac-archive`.
const MAX_THIRD_PARTY_NOTICES_BYTES: u64 = 256 * 1024;
/// Largest `Info.plist` read.
const MAX_INFO_PLIST_BYTES: u64 = 1024 * 1024;
/// Largest public key file read by `verify-feed --pubkey`.
const MAX_PUBKEY_FILE_BYTES: u64 = 4 * 1024;
/// Largest PKCS#8 private key file read by `make-feed --key`.
const MAX_PRIVATE_KEY_FILE_BYTES: u64 = 16 * 1024;

const MODE_SETUID: u32 = 0o4000;
const MODE_SETGID: u32 = 0o2000;
const MODE_STICKY: u32 = 0o1000;
const MODE_WORLD_WRITABLE: u32 = 0o0002;
const MODE_USER_EXEC: u32 = 0o0100;

/// PAX record prefixes under which macOS `tar` stores extended attributes.
const XATTR_PAX_PREFIXES: [&str; 2] = ["LIBARCHIVE.xattr.", "SCHILY.xattr."];

/// Runs one of the subcommands this module owns and returns the summary to print.
pub fn run(subcommand: &str, args: &[String]) -> Result<String, String> {
    match subcommand {
        "make-feed" => run_make_feed(args),
        "verify-feed" => run_verify_feed(args),
        "check-mac-archive" => run_check_mac_archive(args),
        _ => Err(RELEASE_USAGE.to_owned()),
    }
}

// ---------------------------------------------------------------------------------------------
// Flags
// ---------------------------------------------------------------------------------------------

/// `--flag value` pairs, each flag known, single ones given at most once.
struct Flags {
    values: BTreeMap<&'static str, Vec<String>>,
    usage: &'static str,
}

impl Flags {
    fn parse(
        args: &[String],
        single: &[&'static str],
        repeated: &[&'static str],
        usage: &'static str,
    ) -> Result<Self, String> {
        let mut values: BTreeMap<&'static str, Vec<String>> = BTreeMap::new();
        let mut i = 0;
        while i < args.len() {
            let arg = args[i].as_str();
            let (name, is_repeated) = if let Some(name) = single.iter().find(|f| **f == arg) {
                (*name, false)
            } else if let Some(name) = repeated.iter().find(|f| **f == arg) {
                (*name, true)
            } else if arg.starts_with('-') {
                return Err(format!("unknown flag {arg:?}\n{usage}"));
            } else {
                return Err(format!("unexpected argument {arg:?}\n{usage}"));
            };
            let Some(value) = args.get(i + 1) else {
                return Err(format!("{name} needs a value\n{usage}"));
            };
            if value.starts_with("--") {
                return Err(format!("{name} needs a value, got the flag {value:?}\n{usage}"));
            }
            let slot = values.entry(name).or_default();
            if !is_repeated && !slot.is_empty() {
                return Err(format!("{name} given more than once\n{usage}"));
            }
            slot.push(value.clone());
            i += 2;
        }
        Ok(Self { values, usage })
    }

    fn get(&self, name: &str) -> Option<&str> {
        self.values.get(name).and_then(|v| v.first()).map(String::as_str)
    }

    fn require(&self, name: &str) -> Result<&str, String> {
        self.get(name).ok_or_else(|| format!("{name} is required\n{}", self.usage))
    }

    fn all(&self, name: &str) -> &[String] {
        self.values.get(name).map(Vec::as_slice).unwrap_or_default()
    }
}

fn parse_u32_flag(name: &str, raw: &str) -> Result<u32, String> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("{name} must be a whole number, got {raw:?}"));
    }
    raw.parse::<u32>().map_err(|e| format!("{name} {raw:?}: {e}"))
}

// ---------------------------------------------------------------------------------------------
// Files
// ---------------------------------------------------------------------------------------------

/// Reads a whole file, refusing one larger than `cap` bytes without reading past it.
fn read_capped(path: &Path, cap: u64, what: &str) -> Result<Vec<u8>, String> {
    let file = File::open(path).map_err(|e| format!("cannot open {what} {}: {e}", path.display()))?;
    let mut bytes = Vec::new();
    file.take(cap.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| format!("cannot read {what} {}: {e}", path.display()))?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > cap {
        return Err(format!("{what} {} is over the limit of {cap} bytes", path.display()));
    }
    Ok(bytes)
}

/// The exact size and lowercase hex SHA-256 of a regular file, both from one read.
fn pin_file(path: &Path) -> Result<(u64, String), String> {
    let meta = fs::metadata(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("{} is not a regular file", path.display()));
    }
    let mut file = File::open(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut size: u64 = 0;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        size = size.saturating_add(u64::try_from(n).unwrap_or(u64::MAX));
    }
    Ok((size, to_hex(&hasher.finalize())))
}

fn to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// A trusted key for this one process run. `TrustedKey` holds `&'static str`s, made for the
/// built-in list; a CLI run is short and makes at most one, so the few bytes are leaked.
fn leaked_trusted_key(id: &str, public_key: &[u8]) -> TrustedKey {
    TrustedKey {
        id: Box::leak(id.to_owned().into_boxed_str()),
        public_key_b64: Box::leak(STANDARD.encode(public_key).into_boxed_str()),
    }
}

// ---------------------------------------------------------------------------------------------
// make-feed
// ---------------------------------------------------------------------------------------------

/// `cf-host release make-feed`: builds, signs, self-verifies and writes a feed document.
pub fn run_make_feed(args: &[String]) -> Result<String, String> {
    let flags = Flags::parse(
        args,
        &[
            "--channel",
            "--version",
            "--pub-date",
            "--notes-file",
            "--min-protocol",
            "--max-protocol",
            "--min-macos",
            "--min-windows",
            "--key-id",
            "--key",
            "--moved-to",
            "--download-prefix",
            "--out",
        ],
        &["--target"],
        MAKE_FEED_USAGE,
    )?;
    let channel = Channel::from_str(flags.require("--channel")?).map_err(|e| e.to_string())?;
    let version = flags.require("--version")?;
    parse_canonical_semver(version).map_err(|e| e.to_string())?;
    let pub_date = flags.require("--pub-date")?;
    validate_rfc3339(pub_date)?;
    let notes = match flags.get("--notes-file") {
        Some(path) => {
            let cap = u64::try_from(MAX_NOTES_BYTES).unwrap_or(u64::MAX);
            let bytes = read_capped(Path::new(path), cap, "notes file")?;
            String::from_utf8(bytes).map_err(|_| format!("notes file {path} is not UTF-8"))?
        }
        None => String::new(),
    };
    let protocol = ProtocolRange {
        min: parse_u32_flag("--min-protocol", flags.require("--min-protocol")?)?,
        max: parse_u32_flag("--max-protocol", flags.require("--max-protocol")?)?,
    };
    let minimum_system = MinimumSystem {
        macos: flags.get("--min-macos").unwrap_or(DEFAULT_MIN_MACOS).to_owned(),
        windows: flags.get("--min-windows").unwrap_or(DEFAULT_MIN_WINDOWS).to_owned(),
    };
    let key_id = flags.get("--key-id").unwrap_or(DEFAULT_KEY_ID);
    let key_path = Path::new(flags.require("--key")?);
    let moved_to = flags.get("--moved-to").map(str::to_owned);
    let prefix = flags.get("--download-prefix").unwrap_or(DEFAULT_RELEASE_DOWNLOAD_PREFIX);
    let out = Path::new(flags.require("--out")?);

    let mut targets = BTreeMap::new();
    for spec in flags.all("--target") {
        let (name, target) = build_target(spec, version, prefix)?;
        if targets.insert(name.clone(), target).is_some() {
            return Err(format!("--target {name:?} given more than once"));
        }
    }
    if targets.is_empty() && moved_to.is_none() {
        return Err(format!("at least one --target is required unless --moved-to is given\n{MAKE_FEED_USAGE}"));
    }

    let feed = DesktopFeed {
        schema: FEED_SCHEMA_VERSION,
        kind: FEED_KIND.to_owned(),
        channel,
        version: version.to_owned(),
        pub_date: pub_date.to_owned(),
        notes,
        protocol,
        minimum_system,
        moved_to,
        targets,
    };
    let pkcs8 = read_capped(key_path, MAX_PRIVATE_KEY_FILE_BYTES, "signing key")?;
    let envelope = sign_feed_envelope(&feed, key_id, &pkcs8).map_err(|e| e.to_string())?;
    let mut document = serde_json::to_vec_pretty(&envelope).map_err(|e| e.to_string())?;
    document.push(b'\n');
    let len = u64::try_from(document.len()).unwrap_or(u64::MAX);
    if len > MAX_FEED_BYTES {
        return Err(format!("feed document is {len} bytes, over the limit of {MAX_FEED_BYTES}"));
    }

    // Read it back exactly as the app will, under the key that just signed it.
    let pair = Ed25519KeyPair::from_pkcs8(&pkcs8).map_err(|e| format!("invalid PKCS#8 signing key: {e}"))?;
    let public_key = pair.public_key().as_ref().to_vec();
    let own_key = leaked_trusted_key(key_id, &public_key);
    let checked = verify_feed_envelope_bytes(&document, channel, &[own_key]).map_err(|e| e.to_string())?;
    if checked != feed {
        return Err("the signed feed does not read back as the feed that was built".to_owned());
    }

    fs::write(out, &document).map_err(|e| format!("cannot write {}: {e}", out.display()))?;

    let builtin = DEFAULT_TRUSTED_KEYS
        .iter()
        .find(|k| k.id == key_id)
        .and_then(|k| decode_public_key_bytes(k.public_key_b64.as_bytes()).ok());
    let trust = match builtin {
        Some(bytes) if bytes == public_key => "matches the built-in key",
        Some(_) => "does NOT match the built-in key of that id",
        None => "no built-in key has that id",
    };
    let mut summary = format!(
        "wrote {} ({len} bytes): channel {channel}, version {version}, keyId {key_id} ({trust}; public key {})",
        out.display(),
        STANDARD.encode(&public_key)
    );
    if let Some(url) = &feed.moved_to {
        let _ = write!(summary, "\n  movedTo {url}");
    }
    for (name, target) in &feed.targets {
        let _ = write!(summary, "\n  {}", describe_target(name, target));
    }
    Ok(summary)
}

/// Splits `<file>[:<asset-name>]` without mistaking a Windows drive prefix (`C:\...` or `C:/...`)
/// for the optional `:asset-name` separator.
fn split_file_and_asset(rest: &str) -> Option<(&str, &str)> {
    let (file, asset) = rest.rsplit_once(':')?;
    if file.len() == 1
        && file.as_bytes()[0].is_ascii_alphabetic()
        && matches!(asset.as_bytes().first(), Some(b'\\' | b'/'))
    {
        return None;
    }
    Some((file, asset))
}

/// Parses `<name>=<kind>:<file>[:<asset-name>]` and pins the file. The asset name, when given, is
/// after the last `:` (ignoring a Windows drive prefix like `C:\...`), so any other file path
/// holding a `:` must name its asset.
fn build_target(spec: &str, version: &str, prefix: &str) -> Result<(String, FeedTarget), String> {
    let bad = |why: &str| format!("--target {spec:?}: {why} (expected <name>=<kind>:<file>[:<asset-name>])");
    let (name, rest) = spec.split_once('=').ok_or_else(|| bad("no '='"))?;
    let (kind, rest) = rest.split_once(':').ok_or_else(|| bad("no ':' after the kind"))?;
    let kind: FeedTargetKind = serde_json::from_value(serde_json::Value::String(kind.to_owned()))
        .map_err(|_| bad("kind must be macos-app-tar-gz or windows-nsis-setup"))?;
    let (file, asset) = match split_file_and_asset(rest) {
        Some((file, asset)) => (file, asset.to_owned()),
        None => {
            let base = Path::new(rest)
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or_else(|| bad("the file has no UTF-8 base name"))?;
            (rest, base.to_owned())
        }
    };
    if name.is_empty() || file.is_empty() || asset.is_empty() {
        return Err(bad("empty name, file or asset name"));
    }
    let (size, sha256) = pin_file(Path::new(file))?;
    let url = format!("{prefix}/v{version}/{asset}");
    validate_release_download_url(&url, version, prefix).map_err(|e| format!("--target {name:?}: {e}"))?;
    Ok((name.to_owned(), FeedTarget { kind, url, sha256, size }))
}

fn describe_target(name: &str, target: &FeedTarget) -> String {
    let kind = serde_json::to_value(target.kind).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default();
    format!("{name}: {kind} {} bytes sha256 {} {}", target.size, target.sha256, target.url)
}

/// Accepts `YYYY-MM-DDTHH:MM:SS[.frac](Z|±HH:MM)` with every field in range (RFC 3339, upper case).
fn validate_rfc3339(raw: &str) -> Result<(), String> {
    let bad = || format!("--pub-date {raw:?} is not an RFC 3339 date-time like 2026-12-07T10:00:00Z");
    let b = raw.as_bytes();
    let num = |from: usize, len: usize| -> Option<u32> {
        let part = b.get(from..from.checked_add(len)?)?;
        if !part.iter().all(u8::is_ascii_digit) {
            return None;
        }
        std::str::from_utf8(part).ok()?.parse().ok()
    };
    let at = |i: usize, c: u8| b.get(i) == Some(&c);
    if !(at(4, b'-') && at(7, b'-') && at(10, b'T') && at(13, b':') && at(16, b':')) {
        return Err(bad());
    }
    let (Some(year), Some(month), Some(day), Some(hour), Some(minute), Some(second)) =
        (num(0, 4), num(5, 2), num(8, 2), num(11, 2), num(14, 2), num(17, 2))
    else {
        return Err(bad());
    };
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return Err(bad()),
    };
    if day == 0 || day > days || hour > 23 || minute > 59 || second > 60 {
        return Err(bad());
    }
    let mut i = 19;
    if at(i, b'.') {
        i += 1;
        let start = i;
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        if i == start {
            return Err(bad());
        }
    }
    match b.get(i) {
        Some(b'Z') if i + 1 == b.len() => Ok(()),
        Some(b'+' | b'-') if i + 6 == b.len() && at(i + 3, b':') => match (num(i + 1, 2), num(i + 4, 2)) {
            (Some(h), Some(m)) if h <= 23 && m <= 59 => Ok(()),
            _ => Err(bad()),
        },
        _ => Err(bad()),
    }
}

// ---------------------------------------------------------------------------------------------
// verify-feed
// ---------------------------------------------------------------------------------------------

/// `cf-host release verify-feed`: verifies a feed document and, optionally, local files against it.
pub fn run_verify_feed(args: &[String]) -> Result<String, String> {
    let flags = Flags::parse(
        args,
        &["--feed", "--channel", "--pubkey", "--key-id", "--download-prefix", "--expect-version"],
        &["--asset"],
        VERIFY_FEED_USAGE,
    )?;
    let feed_path = Path::new(flags.require("--feed")?);
    let channel = Channel::from_str(flags.require("--channel")?).map_err(|e| e.to_string())?;
    let prefix = flags.get("--download-prefix").unwrap_or(DEFAULT_RELEASE_DOWNLOAD_PREFIX);

    let keys: Vec<TrustedKey> = match flags.get("--pubkey") {
        Some(raw) => {
            let key_id = flags.get("--key-id").unwrap_or(DEFAULT_KEY_ID);
            let text = if Path::new(raw).is_file() {
                read_capped(Path::new(raw), MAX_PUBKEY_FILE_BYTES, "public key file")?
            } else {
                raw.as_bytes().to_vec()
            };
            let public_key = decode_public_key_bytes(trim_ascii(&text))
                .map_err(|e| format!("--pubkey is neither a key file nor a base64 Ed25519 public key: {e}"))?;
            vec![leaked_trusted_key(key_id, &public_key)]
        }
        // The built-in trust list, narrowed to one key only when --key-id is given.
        None => match flags.get("--key-id") {
            Some(id) => {
                let keys: Vec<TrustedKey> = DEFAULT_TRUSTED_KEYS.iter().copied().filter(|k| k.id == id).collect();
                if keys.is_empty() {
                    return Err(format!("no built-in trusted key has keyId {id:?}"));
                }
                keys
            }
            None => DEFAULT_TRUSTED_KEYS.to_vec(),
        },
    };

    let document = read_capped(feed_path, MAX_FEED_BYTES, "feed")?;
    let feed = verify_feed_envelope_bytes(&document, channel, &keys).map_err(|e| e.to_string())?;
    let key_id = serde_json::from_slice::<serde_json::Value>(&document)
        .ok()
        .and_then(|v| v.get("keyId").and_then(|k| k.as_str().map(str::to_owned)))
        .unwrap_or_default();

    if let Some(expected) = flags.get("--expect-version") {
        parse_canonical_semver(expected).map_err(|e| e.to_string())?;
        if feed.version != expected {
            return Err(format!("feed version is {}, expected {expected}", feed.version));
        }
    }
    for (name, target) in &feed.targets {
        validate_release_download_url(&target.url, &feed.version, prefix)
            .map_err(|e| format!("target {name:?}: {e}"))?;
    }

    let mut checked_assets = Vec::new();
    let mut seen = HashSet::new();
    for spec in flags.all("--asset") {
        let (name, path) =
            spec.split_once('=').ok_or_else(|| format!("--asset {spec:?}: expected <target-name>=<file>"))?;
        if !seen.insert(name.to_owned()) {
            return Err(format!("--asset {name:?} given more than once"));
        }
        let target = feed.targets.get(name).ok_or_else(|| format!("--asset {name:?}: the feed has no such target"))?;
        let (size, sha256) = pin_file(Path::new(path))?;
        if size != target.size {
            return Err(format!("--asset {name:?}: {path} is {size} bytes, the feed pins {}", target.size));
        }
        if sha256 != target.sha256 {
            return Err(format!("--asset {name:?}: {path} has sha256 {sha256}, the feed pins {}", target.sha256));
        }
        checked_assets.push(format!("{name} = {path}"));
    }

    let mut summary = format!(
        "feed ok: channel {}, version {}, keyId {key_id}, pubDate {}, protocol {}..={}, minimum macOS {} / Windows {}, \
notes {} bytes, {} target(s)",
        feed.channel,
        feed.version,
        feed.pub_date,
        feed.protocol.min,
        feed.protocol.max,
        feed.minimum_system.macos,
        feed.minimum_system.windows,
        feed.notes.len(),
        feed.targets.len()
    );
    if let Some(url) = &feed.moved_to {
        let _ = write!(summary, "\n  movedTo {url}");
    }
    for (name, target) in &feed.targets {
        let _ = write!(summary, "\n  {}", describe_target(name, target));
    }
    for asset in &checked_assets {
        let _ = write!(summary, "\n  asset matches: {asset}");
    }
    Ok(summary)
}

fn trim_ascii(bytes: &[u8]) -> &[u8] {
    let start = bytes.iter().position(|b| !b.is_ascii_whitespace()).unwrap_or(bytes.len());
    let end = bytes.iter().rposition(|b| !b.is_ascii_whitespace()).map_or(start, |i| i + 1);
    bytes.get(start..end).unwrap_or_default()
}

// ---------------------------------------------------------------------------------------------
// check-mac-archive
// ---------------------------------------------------------------------------------------------

/// The macOS CPU a bundle is built for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacArch {
    Arm64,
    X64,
}

impl MacArch {
    pub fn cpu_type(self) -> u32 {
        match self {
            Self::Arm64 => CPU_TYPE_ARM64,
            Self::X64 => CPU_TYPE_X86_64,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Arm64 => "arm64",
            Self::X64 => "x64",
        }
    }
}

impl FromStr for MacArch {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "arm64" => Ok(Self::Arm64),
            "x64" => Ok(Self::X64),
            other => Err(format!("--arch {other:?} must be arm64 or x64")),
        }
    }
}

/// What `check-mac-archive` checks against.
#[derive(Debug, Clone)]
pub struct MacArchiveCheck {
    pub arch: MacArch,
    /// The newest minimum macOS any Mach-O or `LSMinimumSystemVersion` may ask for.
    pub max_minos: String,
    /// The one top-level directory, e.g. `ConsensFlow 4.app`.
    pub bundle_name: String,
    /// `CF4ReleaseVersion` the `Info.plist` must carry, when given.
    pub expect_version: Option<String>,
}

/// What a passing archive holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacArchiveReport {
    pub entries: usize,
    pub expanded_bytes: u64,
    /// Every Mach-O found: path inside the archive, whether universal, its highest minimum macOS.
    pub mach_os: Vec<(String, bool, String)>,
    pub ls_minimum_system_version: String,
    pub release_version: Option<String>,
}

/// `cf-host release check-mac-archive`: audits a macOS `.app.tar.gz` without unpacking it.
pub fn run_check_mac_archive(args: &[String]) -> Result<String, String> {
    let flags = Flags::parse(
        args,
        &["--archive", "--arch", "--max-minos", "--bundle-name", "--expect-version"],
        &[],
        CHECK_MAC_ARCHIVE_USAGE,
    )?;
    let archive = Path::new(flags.require("--archive")?);
    let check = MacArchiveCheck {
        arch: MacArch::from_str(flags.require("--arch")?)?,
        max_minos: flags.get("--max-minos").unwrap_or(DEFAULT_MIN_MACOS).to_owned(),
        bundle_name: flags.get("--bundle-name").unwrap_or("ConsensFlow 4.app").to_owned(),
        expect_version: flags.get("--expect-version").map(str::to_owned),
    };
    let meta = fs::metadata(archive).map_err(|e| format!("cannot read {}: {e}", archive.display()))?;
    if !meta.is_file() {
        return Err(format!("{} is not a regular file", archive.display()));
    }
    if meta.len() > MAX_ARCHIVE_BYTES {
        return Err(format!("{} is {} bytes, over the limit of {MAX_ARCHIVE_BYTES}", archive.display(), meta.len()));
    }
    let file = File::open(archive).map_err(|e| format!("cannot open {}: {e}", archive.display()))?;
    let report = check_mac_archive(io::BufReader::new(file), &check)?;

    let mut summary = format!(
        "{} ok for {}: {} entries, {} bytes expanded, LSMinimumSystemVersion {} (max {})",
        archive.display(),
        check.arch.as_str(),
        report.entries,
        report.expanded_bytes,
        report.ls_minimum_system_version,
        check.max_minos
    );
    if let Some(version) = &report.release_version {
        let _ = write!(summary, ", CF4ReleaseVersion {version}");
    }
    for (path, universal, minos) in &report.mach_os {
        let shape = if *universal { "universal" } else { "thin" };
        let _ = write!(summary, "\n  Mach-O {path}: {shape}, {} slice minos {minos}", check.arch.as_str());
    }
    Ok(summary)
}

/// Audits a gzip-compressed tar stream of a macOS bundle (see the module docs for the rules).
pub fn check_mac_archive(reader: impl Read, check: &MacArchiveCheck) -> Result<MacArchiveReport, String> {
    let max_minos = parse_os_version(&check.max_minos).map_err(|e| format!("--max-minos: {e}"))?;
    let bundle = check.bundle_name.as_str();
    if bundle.is_empty() || bundle == "." || bundle == ".." || bundle.contains(['/', '\\', ':', '\0']) {
        return Err(format!("--bundle-name {bundle:?} must be one plain directory name"));
    }
    if let Some(version) = &check.expect_version {
        parse_canonical_semver(version).map_err(|e| format!("--expect-version: {e}"))?;
    }
    let refuse = |what: &str| Err(format!("archive refused: {what}"));

    let entries_cap = u64::try_from(MAX_ARCHIVE_ENTRIES).unwrap_or(u64::MAX);
    let stream_cap =
        MAX_EXPANDED_BYTES.saturating_add(entries_cap.saturating_mul(8 * 1024)).saturating_add(1024 * 1024);
    let stream = CappedReader { inner: flate2::read::GzDecoder::new(reader), remaining: stream_cap };
    let mut archive = tar::Archive::new(stream);

    let info_plist_path = format!("{bundle}/Contents/Info.plist");
    let agent_desktop_manifest_path = format!("{bundle}/{AGENT_DESKTOP_MANIFEST_REL}");
    let forbidden_macos_manifest_path = format!("{bundle}/{FORBIDDEN_MACOS_MANIFEST_REL}");
    let notices_path = format!("{bundle}/{THIRD_PARTY_NOTICES_REL}");
    let program_paths: Vec<String> = BUNDLE_PROGRAMS.iter().map(|p| format!("{bundle}/Contents/MacOS/{p}")).collect();
    let mut programs_seen = [false; BUNDLE_PROGRAMS.len()];
    let mut info_plist: Option<Vec<u8>> = None;
    let mut agent_desktop_sha256: Option<String> = None;
    let mut agent_desktop_manifest: Option<Vec<u8>> = None;
    let mut third_party_notices: Option<Vec<u8>> = None;
    let mut seen = HashSet::new();
    let mut entries = 0usize;
    let mut expanded: u64 = 0;
    let mut mach_os = Vec::new();

    for entry in archive.entries().map_err(|e| format!("archive refused: unreadable tar: {e}"))? {
        let mut entry = entry.map_err(|e| format!("archive refused: unreadable tar entry: {e}"))?;
        entries += 1;
        if entries > MAX_ARCHIVE_ENTRIES {
            return refuse(&format!("more than {MAX_ARCHIVE_ENTRIES} entries"));
        }
        let kind = entry.header().entry_type();
        let raw_name = String::from_utf8_lossy(&entry.path_bytes()).into_owned();
        reject_xattr_records(&mut entry, &raw_name)?;
        if kind == tar::EntryType::XGlobalHeader {
            continue;
        }
        let is_dir = match kind {
            tar::EntryType::Regular => false,
            tar::EntryType::Directory => true,
            other => return refuse(&format!("{raw_name:?} is a {other:?} entry (only regular files and directories)")),
        };
        let name_bytes = entry.path_bytes().into_owned();
        let name =
            std::str::from_utf8(&name_bytes).map_err(|_| format!("archive refused: non-UTF-8 name {raw_name:?}"))?;
        let path = canonical_entry_path(name, is_dir, bundle)?;
        if !seen.insert(path.to_lowercase()) {
            return refuse(&format!("{name:?} appears twice (names are compared ignoring case)"));
        }
        let mode =
            entry.header().mode().map_err(|e| format!("archive refused: {name:?} has an unreadable mode: {e}"))?
                & 0o7777;
        for (bit, what) in [
            (MODE_SETUID, "setuid"),
            (MODE_SETGID, "setgid"),
            (MODE_STICKY, "sticky"),
            (MODE_WORLD_WRITABLE, "world-writable"),
        ] {
            if mode & bit != 0 {
                return refuse(&format!("{name:?} is {what} (mode {mode:o})"));
            }
        }
        if is_dir {
            if entry.size() != 0 {
                return refuse(&format!("directory {name:?} carries data"));
            }
            continue;
        }

        let remaining = MAX_EXPANDED_BYTES.saturating_sub(expanded);
        if entry.size() > remaining {
            return refuse(&format!("expands to more than {MAX_EXPANDED_BYTES} bytes"));
        }
        let program = program_paths.iter().position(|p| *p == path);
        let is_plist = path == info_plist_path;
        let is_ad_manifest = path == agent_desktop_manifest_path;
        let is_notices = path == notices_path;
        if path == forbidden_macos_manifest_path {
            return refuse(&format!("{name:?} must live in Contents/Resources, not Contents/MacOS"));
        }
        let mut limited = (&mut entry).take(remaining.saturating_add(1));
        let mut head = Vec::with_capacity(4);
        (&mut limited).take(4).read_to_end(&mut head).map_err(|e| format!("archive refused: reading {name:?}: {e}"))?;
        let looks_mach_o = head.len() == 4
            && matches!(
                u32::from_be_bytes([head[0], head[1], head[2], head[3]]),
                MH_MAGIC | MH_CIGAM | MH_MAGIC_64 | MH_CIGAM_64 | FAT_MAGIC | FAT_MAGIC_64
            );
        let read = if looks_mach_o || is_plist || is_ad_manifest || is_notices || program.is_some() {
            let mut body = head;
            limited.read_to_end(&mut body).map_err(|e| format!("archive refused: reading {name:?}: {e}"))?;
            let read = u64::try_from(body.len()).unwrap_or(u64::MAX);
            if is_plist {
                if read > MAX_INFO_PLIST_BYTES {
                    return refuse(&format!("{name:?} is over {MAX_INFO_PLIST_BYTES} bytes"));
                }
                info_plist = Some(body);
            } else if is_ad_manifest {
                let cap = crate::desktop::agent_desktop::MAX_HELPER_MANIFEST_BYTES;
                if read > cap {
                    return refuse(&format!("{name:?} is over {cap} bytes"));
                }
                agent_desktop_manifest = Some(body);
            } else if is_notices {
                if read > MAX_THIRD_PARTY_NOTICES_BYTES {
                    return refuse(&format!("{name:?} is over {MAX_THIRD_PARTY_NOTICES_BYTES} bytes"));
                }
                third_party_notices = Some(body);
            } else {
                match inspect_mach_o(&body, check.arch, &max_minos)
                    .map_err(|e| format!("archive refused: {name:?}: {e}"))?
                {
                    Some(found) => {
                        if program == Some(AGENT_DESKTOP_PROGRAM_INDEX) {
                            agent_desktop_sha256 = Some(to_hex(&Sha256::digest(&body)));
                        }
                        mach_os.push((path.clone(), found.universal, format_os_version(&found.minos)));
                    }
                    None if program.is_some() => return refuse(&format!("{name:?} is not a Mach-O program")),
                    None => {}
                }
            }
            read
        } else {
            let rest = io::copy(&mut limited, &mut io::sink())
                .map_err(|e| format!("archive refused: reading {name:?}: {e}"))?;
            u64::try_from(head.len()).unwrap_or(u64::MAX).saturating_add(rest)
        };
        expanded = expanded.saturating_add(read);
        if expanded > MAX_EXPANDED_BYTES {
            return refuse(&format!("expands to more than {MAX_EXPANDED_BYTES} bytes"));
        }
        if let Some(i) = program {
            if mode & MODE_USER_EXEC == 0 {
                return refuse(&format!("{name:?} is not executable (mode {mode:o})"));
            }
            programs_seen[i] = true;
        }
    }

    for (path, seen) in program_paths.iter().zip(programs_seen) {
        if !seen {
            return refuse(&format!("{path:?} is missing"));
        }
    }
    let Some(ad_sha256) = agent_desktop_sha256 else {
        return refuse(&format!("{:?} is missing", program_paths[AGENT_DESKTOP_PROGRAM_INDEX]));
    };
    let Some(ad_manifest) = agent_desktop_manifest else {
        return refuse(&format!("{agent_desktop_manifest_path:?} is missing"));
    };
    crate::desktop::agent_desktop::validate_agent_desktop_manifest_bytes(&ad_manifest, &ad_sha256)
        .map_err(|e| format!("archive refused: {agent_desktop_manifest_path:?}: {e}"))?;
    let Some(notices) = third_party_notices else {
        return refuse(&format!("{notices_path:?} is missing"));
    };
    let notices_text =
        std::str::from_utf8(&notices).map_err(|_| format!("archive refused: {notices_path:?} is not UTF-8"))?;
    if !notices_text.contains("Apache License") || !notices_text.contains("agent-desktop") {
        return refuse(&format!("{notices_path:?} is missing required Apache-2.0 / agent-desktop notice text"));
    }
    let Some(plist) = info_plist else {
        return refuse(&format!("{info_plist_path:?} is missing"));
    };
    let plist =
        std::str::from_utf8(&plist).map_err(|_| format!("archive refused: {info_plist_path:?} is not UTF-8 XML"))?;
    if !plist.trim_start().starts_with('<') {
        return refuse(&format!("{info_plist_path:?} is not an XML property list"));
    }
    let ls_minimum = plist_string(plist, "LSMinimumSystemVersion")
        .map_err(|e| format!("archive refused: {info_plist_path:?}: {e}"))?
        .ok_or_else(|| format!("archive refused: {info_plist_path:?} has no LSMinimumSystemVersion"))?;
    let ls_parsed =
        parse_os_version(&ls_minimum).map_err(|e| format!("archive refused: LSMinimumSystemVersion: {e}"))?;
    if ls_parsed > max_minos {
        return refuse(&format!("LSMinimumSystemVersion {ls_minimum} is newer than {}", check.max_minos));
    }
    let release_version =
        plist_string(plist, "CF4ReleaseVersion").map_err(|e| format!("archive refused: {info_plist_path:?}: {e}"))?;
    if let Some(expected) = &check.expect_version {
        match &release_version {
            Some(found) if found == expected => {}
            Some(found) => return refuse(&format!("CF4ReleaseVersion is {found}, expected {expected}")),
            None => return refuse(&format!("{info_plist_path:?} has no CF4ReleaseVersion")),
        }
    }

    Ok(MacArchiveReport {
        entries,
        expanded_bytes: expanded,
        mach_os,
        ls_minimum_system_version: ls_minimum,
        release_version,
    })
}

/// Refuses an entry (or a PAX global header) carrying extended-attribute records.
fn reject_xattr_records<R: Read>(entry: &mut tar::Entry<'_, R>, name: &str) -> Result<(), String> {
    let Some(records) = entry.pax_extensions().map_err(|e| format!("archive refused: PAX header of {name:?}: {e}"))?
    else {
        return Ok(());
    };
    for record in records {
        let record = record.map_err(|e| format!("archive refused: malformed PAX record before {name:?}: {e}"))?;
        let key = record.key().map_err(|_| format!("archive refused: non-UTF-8 PAX key before {name:?}"))?;
        if XATTR_PAX_PREFIXES.iter().any(|p| key.starts_with(p)) {
            return Err(format!(
                "archive refused: {name:?} carries the macOS extended attribute record {key:?} \
(make the archive with COPYFILE_DISABLE=1 and --no-xattrs)"
            ));
        }
    }
    Ok(())
}

/// The entry's path without a directory's trailing `/`, after checking it is a plain relative path
/// under `bundle` with no macOS metadata files.
fn canonical_entry_path(name: &str, is_dir: bool, bundle: &str) -> Result<String, String> {
    let refuse = |why: &str| Err(format!("archive refused: {name:?} {why}"));
    if name.contains('\\') {
        return refuse("has a backslash");
    }
    if name.contains('\0') {
        return refuse("has a NUL");
    }
    if name.starts_with('/') {
        return refuse("is absolute");
    }
    let path = match name.strip_suffix('/') {
        Some(stripped) if is_dir => stripped,
        Some(_) => return refuse("is a file whose name ends with '/'"),
        None => name,
    };
    let parts: Vec<&str> = path.split('/').collect();
    for part in &parts {
        match *part {
            ".." => return refuse("climbs out with '..'"),
            "." | "" => return refuse("is not a plain path (empty or '.' component)"),
            ".DS_Store" | "__MACOSX" => return refuse("is macOS Finder metadata"),
            p if p.starts_with("._") => return refuse("is an AppleDouble metadata file"),
            p if p.contains(':') => return refuse("has a ':'"),
            _ => {}
        }
    }
    if parts.first() != Some(&bundle) {
        return refuse(&format!("is outside {bundle:?}"));
    }
    if parts.len() == 1 && !is_dir {
        return refuse("must be the bundle directory");
    }
    Ok(path.to_owned())
}

/// The `<string>` value right after `<key>{key}</key>`; `None` if the key is absent. A key given
/// twice, or not followed by a `<string>`, is refused. Comments are dropped first.
fn plist_string(xml: &str, key: &str) -> Result<Option<String>, String> {
    let mut text = String::with_capacity(xml.len());
    let mut rest = xml;
    while let Some(start) = rest.find("<!--") {
        text.push_str(&rest[..start]);
        let after = &rest[start + 4..];
        let end = after.find("-->").ok_or("an unterminated XML comment")?;
        rest = &after[end + 3..];
    }
    text.push_str(rest);

    let needle = format!("<key>{key}</key>");
    let mut found = None;
    let mut search = text.as_str();
    while let Some(at) = search.find(&needle) {
        if found.is_some() {
            return Err(format!("{key} is given more than once"));
        }
        let after = search[at + needle.len()..].trim_start();
        let value = after
            .strip_prefix("<string>")
            .and_then(|v| v.split_once("</string>"))
            .map(|(v, _)| v.trim().to_owned())
            .ok_or_else(|| format!("{key} is not followed by a <string>"))?;
        found = Some(value);
        search = &search[at + needle.len()..];
    }
    Ok(found)
}

fn format_os_version(parts: &[u32]) -> String {
    parts.iter().map(u32::to_string).collect::<Vec<_>>().join(".")
}

/// A Mach-O found in the archive.
#[derive(Debug, Clone, PartialEq, Eq)]
struct MachOFound {
    universal: bool,
    /// The highest minimum macOS over the slices for the requested arch, as `[major, minor, patch]`.
    minos: Vec<u32>,
}

/// Inspects bytes that start with a Mach-O or universal magic. `Ok(None)` means not a Mach-O after
/// all (a Java class file sharing `0xcafebabe`). Anything else that cannot be read in full, has no
/// slice for `arch`, or whose minimum macOS is unknown or above `max_minos` is an error.
fn inspect_mach_o(bytes: &[u8], arch: MacArch, max_minos: &[u32]) -> Result<Option<MachOFound>, String> {
    let Some(magic) = read_u32(bytes, 0, true) else {
        return Ok(None);
    };
    let found = match magic {
        MH_MAGIC | MH_CIGAM | MH_MAGIC_64 | MH_CIGAM_64 => {
            MachOFound { universal: false, minos: inspect_thin(bytes, arch)? }
        }
        FAT_MAGIC | FAT_MAGIC_64 => {
            let truncated = || "truncated universal header".to_owned();
            let count = read_u32(bytes, 4, true).ok_or_else(truncated)?;
            if count == 0 || count > MAX_FAT_ARCHES {
                if magic == FAT_MAGIC {
                    return Ok(None);
                }
                return Err(format!("universal binary with {count} slices"));
            }
            let is64 = magic == FAT_MAGIC_64;
            let stride = if is64 { 32 } else { 20 };
            let mut best: Option<Vec<u32>> = None;
            let mut cpus = Vec::new();
            for i in 0..usize::try_from(count).map_err(|_| truncated())? {
                let at = 8 + i * stride;
                let cpu = read_u32(bytes, at, true).ok_or_else(truncated)?;
                cpus.push(format!("{cpu:#x}"));
                let (offset, size) = if is64 {
                    (read_u64(bytes, at + 8).ok_or_else(truncated)?, read_u64(bytes, at + 16).ok_or_else(truncated)?)
                } else {
                    (
                        u64::from(read_u32(bytes, at + 8, true).ok_or_else(truncated)?),
                        u64::from(read_u32(bytes, at + 12, true).ok_or_else(truncated)?),
                    )
                };
                if cpu != arch.cpu_type() {
                    continue;
                }
                let slice = usize::try_from(offset)
                    .ok()
                    .zip(usize::try_from(size).ok())
                    .and_then(|(o, s)| bytes.get(o..o.checked_add(s)?))
                    .ok_or_else(|| format!("slice {i} ({offset}+{size}) runs past the end of the file"))?;
                let minos = inspect_thin(slice, arch).map_err(|e| format!("slice {i}: {e}"))?;
                if best.as_ref().is_none_or(|b| minos > *b) {
                    best = Some(minos);
                }
            }
            let minos = best.ok_or_else(|| {
                format!("universal binary has no {} slice (cputypes {})", arch.as_str(), cpus.join(", "))
            })?;
            MachOFound { universal: true, minos }
        }
        _ => return Ok(None),
    };
    if found.minos.as_slice() > max_minos {
        return Err(format!(
            "minimum macOS {} is newer than {}",
            format_os_version(&found.minos),
            format_os_version(max_minos)
        ));
    }
    Ok(Some(found))
}

/// Reads one thin Mach-O: its CPU must be `arch`; returns the highest minimum macOS its load
/// commands name, failing when none does or a command runs past the end.
fn inspect_thin(bytes: &[u8], arch: MacArch) -> Result<Vec<u32>, String> {
    let truncated = || "truncated Mach-O".to_owned();
    let magic = read_u32(bytes, 0, true).ok_or_else(truncated)?;
    let (big, header_len) = match magic {
        MH_MAGIC => (true, 28usize),
        MH_CIGAM => (false, 28),
        MH_MAGIC_64 => (true, 32),
        MH_CIGAM_64 => (false, 32),
        other => return Err(format!("not a thin Mach-O (magic {other:#010x})")),
    };
    if bytes.len() < header_len {
        return Err(truncated());
    }
    let cpu = read_u32(bytes, 4, big).ok_or_else(truncated)?;
    if cpu != arch.cpu_type() {
        return Err(format!("built for cputype {cpu:#x}, not {} ({:#x})", arch.as_str(), arch.cpu_type()));
    }
    let ncmds = read_u32(bytes, 16, big).ok_or_else(truncated)?;
    let sizeofcmds = usize::try_from(read_u32(bytes, 20, big).ok_or_else(truncated)?).map_err(|_| truncated())?;
    let end = header_len.checked_add(sizeofcmds).filter(|end| *end <= bytes.len()).ok_or_else(truncated)?;
    let mut minos: Option<Vec<u32>> = None;
    let mut at = header_len;
    for _ in 0..ncmds {
        let cmd = read_u32(bytes, at, big).filter(|_| at + 8 <= end).ok_or_else(truncated)?;
        let size = usize::try_from(read_u32(bytes, at + 4, big).ok_or_else(truncated)?).map_err(|_| truncated())?;
        let next = at
            .checked_add(size)
            .filter(|next| size >= 8 && *next <= end)
            .ok_or_else(|| format!("load command at {at} has size {size}, outside the load commands"))?;
        let packed = match cmd {
            LC_BUILD_VERSION => {
                if size < 24 {
                    return Err("LC_BUILD_VERSION too short".to_owned());
                }
                let platform = read_u32(bytes, at + 8, big).ok_or_else(truncated)?;
                if platform == PLATFORM_MACOS {
                    Some(read_u32(bytes, at + 12, big).ok_or_else(truncated)?)
                } else {
                    None
                }
            }
            LC_VERSION_MIN_MACOSX => {
                if size < 16 {
                    return Err("LC_VERSION_MIN_MACOSX too short".to_owned());
                }
                Some(read_u32(bytes, at + 8, big).ok_or_else(truncated)?)
            }
            _ => None,
        };
        if let Some(v) = packed {
            let version = vec![(v >> 16) & 0xffff, (v >> 8) & 0xff, v & 0xff];
            if minos.as_ref().is_none_or(|m| version > *m) {
                minos = Some(version);
            }
        }
        at = next;
    }
    minos.ok_or_else(|| "no LC_BUILD_VERSION (macOS) or LC_VERSION_MIN_MACOSX: minimum macOS unknown".to_owned())
}

fn read_u32(bytes: &[u8], at: usize, big: bool) -> Option<u32> {
    let raw: [u8; 4] = bytes.get(at..at.checked_add(4)?)?.try_into().ok()?;
    Some(if big { u32::from_be_bytes(raw) } else { u32::from_le_bytes(raw) })
}

/// Universal headers are big-endian.
fn read_u64(bytes: &[u8], at: usize) -> Option<u64> {
    let raw: [u8; 8] = bytes.get(at..at.checked_add(8)?)?.try_into().ok()?;
    Some(u64::from_be_bytes(raw))
}

/// Fails a read once more than `remaining` bytes have come through.
struct CappedReader<R> {
    inner: R,
    remaining: u64,
}

impl<R: Read> Read for CappedReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.remaining == 0 {
            let mut probe = [0u8; 1];
            return match self.inner.read(&mut probe)? {
                0 => Ok(0),
                _ => Err(io::Error::other("decompressed archive stream exceeds its limit")),
            };
        }
        let max = buf.len().min(usize::try_from(self.remaining).unwrap_or(usize::MAX));
        let n = self.inner.read(&mut buf[..max])?;
        self.remaining = self.remaining.saturating_sub(u64::try_from(n).unwrap_or(u64::MAX));
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::release::generate_ed25519_keypair;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::io::Cursor;
    use std::path::PathBuf;

    const BUNDLE: &str = "ConsensFlow 4.app";
    const PREFIX: &str = "https://github.com/ngvoicu/consensflow-4/releases/download";

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    fn path_str(p: &Path) -> String {
        p.to_str().unwrap().to_owned()
    }

    // ----- make-feed / verify-feed -------------------------------------------------------------

    struct Release {
        dir: tempfile::TempDir,
        key: PathBuf,
        pubkey_b64: String,
        mac: PathBuf,
        win: PathBuf,
        out: PathBuf,
    }

    impl Release {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let (pkcs8, public) = generate_ed25519_keypair().unwrap();
            let key = dir.path().join("signing.pkcs8");
            fs::write(&key, pkcs8).unwrap();
            let mac = dir.path().join("ConsensFlow4-4.0.0-alpha.7-macos-arm64.app.tar.gz");
            fs::write(&mac, b"mac archive bytes").unwrap();
            let win = dir.path().join("local-setup.exe");
            fs::write(&win, b"windows setup bytes!").unwrap();
            let out = dir.path().join("alpha.json");
            Self { pubkey_b64: STANDARD.encode(public), dir, key, mac, win, out }
        }

        fn make_args(&self) -> Vec<String> {
            let mac = format!("macos-arm64=macos-app-tar-gz:{}", path_str(&self.mac));
            let win = format!(
                "windows-x64=windows-nsis-setup:{}:ConsensFlow4-4.0.0-alpha.7-windows-x64-setup.exe",
                path_str(&self.win)
            );
            args(&[
                "--channel",
                "alpha",
                "--version",
                "4.0.0-alpha.7",
                "--pub-date",
                "2026-12-07T10:00:00Z",
                "--min-protocol",
                "1",
                "--max-protocol",
                "3",
                "--key",
                &path_str(&self.key),
                "--out",
                &path_str(&self.out),
                "--target",
                &mac,
                "--target",
                &win,
            ])
        }

        fn verify_args(&self, extra: &[&str]) -> Vec<String> {
            let mut a = args(&["--feed", &path_str(&self.out), "--channel", "alpha", "--pubkey", &self.pubkey_b64]);
            a.extend(args(extra));
            a
        }
    }

    #[test]
    fn make_feed_then_verify_feed_round_trips() {
        let r = Release::new();
        let summary = run_make_feed(&r.make_args()).unwrap();
        assert!(summary.contains("version 4.0.0-alpha.7"), "{summary}");
        let doc = fs::read(&r.out).unwrap();
        assert_eq!(doc.last(), Some(&b'\n'));

        let feed = verify_feed_envelope_bytes(
            &doc,
            Channel::Alpha,
            &[leaked_trusted_key("k1", &STANDARD.decode(&r.pubkey_b64).unwrap())],
        )
        .unwrap();
        let mac = &feed.targets["macos-arm64"];
        assert_eq!(mac.size, 17);
        assert_eq!(mac.sha256, to_hex(&Sha256::digest(b"mac archive bytes")));
        assert_eq!(mac.url, format!("{PREFIX}/v4.0.0-alpha.7/ConsensFlow4-4.0.0-alpha.7-macos-arm64.app.tar.gz"));
        assert_eq!(
            feed.targets["windows-x64"].url,
            format!("{PREFIX}/v4.0.0-alpha.7/ConsensFlow4-4.0.0-alpha.7-windows-x64-setup.exe")
        );
        assert_eq!(feed.minimum_system, MinimumSystem::default());

        let mac_asset = format!("macos-arm64={}", path_str(&r.mac));
        let win_asset = format!("windows-x64={}", path_str(&r.win));
        let ok = run_verify_feed(&r.verify_args(&[
            "--expect-version",
            "4.0.0-alpha.7",
            "--asset",
            &mac_asset,
            "--asset",
            &win_asset,
        ]))
        .unwrap();
        assert!(ok.contains("asset matches: macos-arm64"), "{ok}");

        // The key from a file works too.
        let pub_file = r.dir.path().join("public.key");
        fs::write(&pub_file, format!("{}\n", r.pubkey_b64)).unwrap();
        let from_file = args(&["--feed", &path_str(&r.out), "--channel", "alpha", "--pubkey", &path_str(&pub_file)]);
        run_verify_feed(&from_file).unwrap();
    }

    #[test]
    fn verify_feed_rejects_tampered_asset_wrong_version_channel_and_key() {
        let r = Release::new();
        run_make_feed(&r.make_args()).unwrap();

        let tampered = r.dir.path().join("tampered.tar.gz");
        fs::write(&tampered, b"mac archive byteZ").unwrap();
        let asset = format!("macos-arm64={}", path_str(&tampered));
        let err = run_verify_feed(&r.verify_args(&["--asset", &asset])).unwrap_err();
        assert!(err.contains("sha256"), "{err}");

        let short = r.dir.path().join("short.tar.gz");
        fs::write(&short, b"mac").unwrap();
        let asset = format!("macos-arm64={}", path_str(&short));
        assert!(run_verify_feed(&r.verify_args(&["--asset", &asset])).unwrap_err().contains("bytes"));

        let asset = format!("linux-x64={}", path_str(&r.mac));
        assert!(run_verify_feed(&r.verify_args(&["--asset", &asset])).unwrap_err().contains("no such target"));

        let err = run_verify_feed(&r.verify_args(&["--expect-version", "4.0.0-alpha.8"])).unwrap_err();
        assert!(err.contains("expected 4.0.0-alpha.8"), "{err}");

        let wrong_channel = args(&["--feed", &path_str(&r.out), "--channel", "stable", "--pubkey", &r.pubkey_b64]);
        assert!(run_verify_feed(&wrong_channel).is_err());

        // The built-in key did not sign this feed.
        let builtin = args(&["--feed", &path_str(&r.out), "--channel", "alpha"]);
        assert!(run_verify_feed(&builtin).is_err());

        let other_prefix = r.verify_args(&["--download-prefix", "https://example.com/releases"]);
        assert!(run_verify_feed(&other_prefix).unwrap_err().contains("not under"));

        // A changed byte in the document fails the signature.
        let doc = fs::read_to_string(&r.out).unwrap().replace("alpha.7", "alpha.9");
        fs::write(&r.out, doc).unwrap();
        assert!(run_verify_feed(&r.verify_args(&[])).is_err());
    }

    #[test]
    fn make_feed_enforces_notes_limit_and_targets() {
        let r = Release::new();
        let notes = r.dir.path().join("notes.md");
        fs::write(&notes, "a".repeat(MAX_NOTES_BYTES)).unwrap();
        let mut a = r.make_args();
        a.extend(args(&["--notes-file", &path_str(&notes)]));
        run_make_feed(&a).unwrap();

        fs::write(&notes, "a".repeat(MAX_NOTES_BYTES + 1)).unwrap();
        assert!(run_make_feed(&a).unwrap_err().contains("over the limit"));

        fs::write(&notes, [0xffu8, 0xfe]).unwrap();
        assert!(run_make_feed(&a).unwrap_err().contains("not UTF-8"));

        // Duplicate target names.
        let mut dup = r.make_args();
        dup.extend(args(&["--target", &format!("macos-arm64=macos-app-tar-gz:{}", path_str(&r.mac))]));
        assert!(run_make_feed(&dup).unwrap_err().contains("more than once"));

        // An asset name without the version is refused.
        let mut bad_asset = r.make_args();
        bad_asset.truncate(bad_asset.len() - 4);
        bad_asset.extend(args(&["--target", &format!("macos-arm64=macos-app-tar-gz:{}:cf.tar.gz", path_str(&r.mac))]));
        assert!(run_make_feed(&bad_asset).is_err());

        // No target and no move.
        let mut none = r.make_args();
        none.truncate(none.len() - 4);
        assert!(run_make_feed(&none).unwrap_err().contains("at least one --target"));
    }

    #[test]
    fn make_feed_with_moved_to_needs_no_target() {
        let r = Release::new();
        let mut a = r.make_args();
        a.truncate(a.len() - 4);
        a.extend(args(&["--moved-to", "https://feeds.example.com/cf4/alpha.json"]));
        run_make_feed(&a).unwrap();
        let ok = run_verify_feed(&r.verify_args(&[])).unwrap();
        assert!(ok.contains("movedTo https://feeds.example.com/cf4/alpha.json"), "{ok}");
        assert!(ok.contains("0 target(s)"), "{ok}");

        let mut insecure = r.make_args();
        insecure.extend(args(&["--moved-to", "http://feeds.example.com/alpha.json"]));
        assert!(run_make_feed(&insecure).is_err());
    }

    #[test]
    fn make_feed_refuses_bad_flags_and_values() {
        let r = Release::new();
        let mut unknown = r.make_args();
        unknown.extend(args(&["--force", "yes"]));
        assert!(run_make_feed(&unknown).unwrap_err().contains("unknown flag \"--force\""));

        let mut twice = r.make_args();
        twice.extend(args(&["--channel", "alpha"]));
        assert!(run_make_feed(&twice).unwrap_err().contains("more than once"));

        let mut missing_value = r.make_args();
        missing_value.push("--notes-file".to_owned());
        assert!(run_make_feed(&missing_value).unwrap_err().contains("needs a value"));

        for (flag, value) in [
            ("--pub-date", "2026-02-30T10:00:00Z"),
            ("--pub-date", "2026-12-07 10:00:00Z"),
            ("--pub-date", "2026-12-07T10:00:00"),
            ("--version", "v4.0.0"),
            ("--channel", "Alpha"),
            ("--min-protocol", "-1"),
        ] {
            let mut a = r.make_args();
            let i = a.iter().position(|x| x == flag).unwrap();
            a[i + 1] = value.to_owned();
            assert!(run_make_feed(&a).is_err(), "{flag} {value} accepted");
        }
        // A stable feed cannot carry a prerelease.
        let mut stable = r.make_args();
        stable[1] = "stable".to_owned();
        assert!(run_make_feed(&stable).is_err());

        assert!(run_verify_feed(&args(&["--feed", "x", "--channel", "alpha", "--bogus", "1"]))
            .unwrap_err()
            .contains("unknown flag"));
        assert!(run_check_mac_archive(&args(&["--archive", "x", "--arch", "arm64", "--extra", "1"]))
            .unwrap_err()
            .contains("unknown flag"));
    }

    #[test]
    fn rfc3339_accepts_offsets_and_fractions() {
        for ok in ["2026-12-07T10:00:00Z", "2024-02-29T23:59:60.123Z", "2026-12-07T10:00:00+02:00"] {
            validate_rfc3339(ok).unwrap();
        }
        for bad in ["2025-02-29T00:00:00Z", "2026-12-07T24:00:00Z", "2026-12-07T10:00:00.Z", "2026-12-07T10:00:00+2:00"]
        {
            assert!(validate_rfc3339(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn bare_release_usage_keeps_the_probe_prefix() {
        assert!(RELEASE_USAGE.starts_with("usage: cf-host release keygen|sign|make-feed|verify-feed|check-mac-archive"));
        assert_eq!(run("nope", &[]).unwrap_err(), RELEASE_USAGE);
    }

    // ----- Mach-O fixtures ---------------------------------------------------------------------

    const V10_15: u32 = (10 << 16) | (15 << 8);
    const V11: u32 = 11 << 16;
    const V12: u32 = 12 << 16;

    fn le(words: &[u32]) -> Vec<u8> {
        words.iter().flat_map(|w| w.to_le_bytes()).collect()
    }

    fn build_version(minos: u32) -> Vec<u8> {
        le(&[LC_BUILD_VERSION, 24, PLATFORM_MACOS, minos, minos, 0])
    }

    fn version_min(version: u32) -> Vec<u8> {
        le(&[LC_VERSION_MIN_MACOSX, 16, version, version])
    }

    /// A little-endian 64-bit Mach-O executable with `cmds` as its load commands.
    fn thin(cpu: u32, cmds: &[Vec<u8>]) -> Vec<u8> {
        let body: Vec<u8> = cmds.concat();
        let ncmds = u32::try_from(cmds.len()).unwrap();
        let size = u32::try_from(body.len()).unwrap();
        let mut out = le(&[MH_MAGIC_64, cpu, 0, 2, ncmds, size, 0, 0]);
        out.extend(body);
        out.extend([0u8; 16]);
        out
    }

    fn fat(slices: &[(u32, Vec<u8>)]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend(FAT_MAGIC.to_be_bytes());
        out.extend(u32::try_from(slices.len()).unwrap().to_be_bytes());
        let mut offset = 8 + 20 * slices.len();
        offset = offset.next_multiple_of(16);
        let mut data = Vec::new();
        for (cpu, bytes) in slices {
            for w in [*cpu, 0, u32::try_from(offset).unwrap(), u32::try_from(bytes.len()).unwrap(), 4] {
                out.extend(w.to_be_bytes());
            }
            data.push((offset, bytes));
            offset = (offset + bytes.len()).next_multiple_of(16);
        }
        for (at, bytes) in data {
            out.resize(at, 0);
            out.extend(bytes.iter());
        }
        out
    }

    fn arm(minos: u32) -> Vec<u8> {
        thin(CPU_TYPE_ARM64, &[build_version(minos)])
    }

    // ----- archive fixtures --------------------------------------------------------------------

    enum Kind {
        File,
        Dir,
        Symlink(&'static str),
        GlobalPax,
        RawName,
    }

    struct Ent {
        path: String,
        kind: Kind,
        mode: u32,
        data: Vec<u8>,
        pax: Vec<(&'static str, &'static [u8])>,
    }

    fn file(path: &str, mode: u32, data: impl Into<Vec<u8>>) -> Ent {
        Ent { path: format!("{BUNDLE}/{path}"), kind: Kind::File, mode, data: data.into(), pax: vec![] }
    }

    fn dir(path: &str) -> Ent {
        let path = if path.is_empty() { format!("{BUNDLE}/") } else { format!("{BUNDLE}/{path}/") };
        Ent { path, kind: Kind::Dir, mode: 0o755, data: vec![], pax: vec![] }
    }

    fn plist(minos: &str, version: &str) -> String {
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\">\n<dict>\n  \
<key>CFBundleExecutable</key><string>cf-desktop</string>\n  <key>CF4ReleaseVersion</key><string>{version}</string>\n  \
<key>LSMinimumSystemVersion</key><string>{minos}</string>\n</dict>\n</plist>\n"
        )
    }

    fn ad_manifest_json(binary_bytes: &[u8]) -> Vec<u8> {
        let sha = to_hex(&Sha256::digest(binary_bytes));
        format!(
            "{{\n  \"schemaVersion\": 1,\n  \"cf4Reviewed\": true,\n  \"macLegacySweepRemoved\": true,\n  \"sha256\": \"{sha}\"\n}}\n"
        )
        .into_bytes()
    }

    fn bundle_with(binary: impl Fn() -> Vec<u8>) -> Vec<Ent> {
        let ad = binary();
        let ad_manifest = ad_manifest_json(&ad);
        vec![
            dir(""),
            dir("Contents"),
            dir("Contents/MacOS"),
            dir("Contents/Resources"),
            file("Contents/Info.plist", 0o644, plist("11.0", "4.0.0-alpha.7")),
            file("Contents/MacOS/cf-desktop", 0o755, binary()),
            file("Contents/MacOS/cf-host", 0o755, binary()),
            file("Contents/MacOS/cf4", 0o755, binary()),
            file("Contents/Resources/ConsensFlow4.icns", 0o644, b"icns\0\0\0\x08".to_vec()),
            file("Contents/MacOS/agent-desktop", 0o755, ad),
            file("Contents/Resources/agent-desktop.manifest.json", 0o644, ad_manifest),
            file(
                "Contents/Resources/THIRD_PARTY_NOTICES.md",
                0o644,
                b"vercel-labs/agent-desktop\nApache License, Version 2.0\n".to_vec(),
            ),
        ]
    }

    fn good_bundle() -> Vec<Ent> {
        bundle_with(|| arm(V11))
    }

    fn tgz(entries: &[Ent]) -> Vec<u8> {
        let mut b = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
        for e in entries {
            if !e.pax.is_empty() {
                b.append_pax_extensions(e.pax.iter().copied()).unwrap();
            }
            let mut h = tar::Header::new_gnu();
            h.set_mode(e.mode);
            h.set_mtime(0);
            match &e.kind {
                Kind::File => {
                    h.set_entry_type(tar::EntryType::Regular);
                    h.set_size(e.data.len() as u64);
                    b.append_data(&mut h, &e.path, e.data.as_slice()).unwrap();
                }
                Kind::Dir => {
                    h.set_entry_type(tar::EntryType::Directory);
                    h.set_size(0);
                    b.append_data(&mut h, &e.path, io::empty()).unwrap();
                }
                Kind::Symlink(target) => {
                    h.set_entry_type(tar::EntryType::Symlink);
                    h.set_size(0);
                    b.append_link(&mut h, &e.path, target).unwrap();
                }
                Kind::GlobalPax => {
                    h.set_entry_type(tar::EntryType::XGlobalHeader);
                    h.set_size(e.data.len() as u64);
                    b.append_data(&mut h, &e.path, e.data.as_slice()).unwrap();
                }
                Kind::RawName => {
                    h.set_entry_type(tar::EntryType::Regular);
                    h.set_size(e.data.len() as u64);
                    let name = &mut h.as_old_mut().name;
                    name[..e.path.len()].copy_from_slice(e.path.as_bytes());
                    h.set_cksum();
                    b.append(&h, e.data.as_slice()).unwrap();
                }
            }
        }
        b.into_inner().unwrap().finish().unwrap()
    }

    fn check(arch: MacArch) -> MacArchiveCheck {
        MacArchiveCheck {
            arch,
            max_minos: "11.0".to_owned(),
            bundle_name: BUNDLE.to_owned(),
            expect_version: Some("4.0.0-alpha.7".to_owned()),
        }
    }

    fn audit(entries: &[Ent]) -> Result<MacArchiveReport, String> {
        check_mac_archive(Cursor::new(tgz(entries)), &check(MacArch::Arm64))
    }

    fn refused(entries: &[Ent], needle: &str) {
        let err = audit(entries).unwrap_err();
        assert!(err.contains(needle), "expected {needle:?} in {err:?}");
    }

    // ----- check-mac-archive -------------------------------------------------------------------

    #[test]
    fn thin_arm64_bundle_passes() {
        let report = audit(&good_bundle()).unwrap();
        assert_eq!(report.entries, 12);
        assert_eq!(report.mach_os.len(), 4);
        assert!(report.mach_os.iter().all(|(_, universal, minos)| !universal && minos == "11.0.0"));
        assert_eq!(report.ls_minimum_system_version, "11.0");
        assert_eq!(report.release_version.as_deref(), Some("4.0.0-alpha.7"));
    }

    #[test]
    fn thin_x86_64_bundle_passes_and_wrong_arch_is_refused() {
        let entries = bundle_with(|| thin(CPU_TYPE_X86_64, &[build_version(V11)]));
        check_mac_archive(Cursor::new(tgz(&entries)), &check(MacArch::X64)).unwrap();
        let err = check_mac_archive(Cursor::new(tgz(&entries)), &check(MacArch::Arm64)).unwrap_err();
        assert!(err.contains("not arm64"), "{err}");
        let err = check_mac_archive(Cursor::new(tgz(&good_bundle())), &check(MacArch::X64)).unwrap_err();
        assert!(err.contains("not x64"), "{err}");
    }

    #[test]
    fn universal_bundle_passes_for_both_arches() {
        let universal =
            || fat(&[(CPU_TYPE_X86_64, thin(CPU_TYPE_X86_64, &[version_min(V10_15)])), (CPU_TYPE_ARM64, arm(V11))]);
        let entries = bundle_with(universal);
        let report = check_mac_archive(Cursor::new(tgz(&entries)), &check(MacArch::Arm64)).unwrap();
        assert!(report.mach_os.iter().all(|(_, universal, minos)| *universal && minos == "11.0.0"));
        let report = check_mac_archive(Cursor::new(tgz(&entries)), &check(MacArch::X64)).unwrap();
        assert!(report.mach_os.iter().all(|(_, _, minos)| minos == "10.15.0"));

        // Universal without the requested slice.
        let x86_only = bundle_with(|| fat(&[(CPU_TYPE_X86_64, thin(CPU_TYPE_X86_64, &[build_version(V11)]))]));
        refused(&x86_only, "no arm64 slice");
        // A slice that says arm64 in the fat table but is x86_64 inside.
        let lying = bundle_with(|| fat(&[(CPU_TYPE_ARM64, thin(CPU_TYPE_X86_64, &[build_version(V11)]))]));
        refused(&lying, "not arm64");
    }

    #[test]
    fn minimum_macos_from_load_commands_is_enforced() {
        refused(&bundle_with(|| arm(V12)), "minimum macOS 12.0.0 is newer than 11.0.0");
        audit(&bundle_with(|| thin(CPU_TYPE_ARM64, &[version_min(V10_15)]))).unwrap();
        refused(&bundle_with(|| thin(CPU_TYPE_ARM64, &[version_min(V12)])), "newer than");
        // Neither load command: unknown is refused.
        refused(&bundle_with(|| thin(CPU_TYPE_ARM64, &[le(&[0x19, 8])])), "minimum macOS unknown");
        // A non-macOS LC_BUILD_VERSION alone does not count.
        refused(
            &bundle_with(|| thin(CPU_TYPE_ARM64, &[le(&[LC_BUILD_VERSION, 24, 2, V11, V11, 0])])),
            "minimum macOS unknown",
        );
        // A universal binary is held to the newest of its matching slices.
        refused(&bundle_with(|| fat(&[(CPU_TYPE_ARM64, arm(V11)), (CPU_TYPE_ARM64, arm(V12))])), "newer than");
        // Higher --max-minos lets 12.0 through.
        let mut relaxed = check(MacArch::Arm64);
        relaxed.max_minos = "12.0".to_owned();
        check_mac_archive(Cursor::new(tgz(&bundle_with(|| arm(V12)))), &relaxed).unwrap();
    }

    #[test]
    fn java_class_files_are_not_mach_o() {
        let mut class = vec![0xca, 0xfe, 0xba, 0xbe, 0x00, 0x00, 0x00, 0x34];
        class.extend(b"rest of a class file");
        let mut entries = good_bundle();
        entries.push(file("Contents/Resources/Main.class", 0o644, class.clone()));
        let report = audit(&entries).unwrap();
        assert_eq!(report.mach_os.len(), 4);
        assert_eq!(inspect_mach_o(&class, MacArch::Arm64, &[11, 0, 0]).unwrap(), None);
        // ...but a program that is one is refused.
        let java_program = bundle_with(|| class.clone());
        refused(&java_program, "is not a Mach-O program");
    }

    #[test]
    fn truncated_and_malformed_mach_o_are_refused() {
        let mut short = arm(V11);
        short.truncate(40);
        refused(&bundle_with(|| short.clone()), "truncated Mach-O");
        refused(&bundle_with(|| arm(V11)[..10].to_vec()), "truncated Mach-O");
        // A load command whose size runs past sizeofcmds.
        refused(&bundle_with(|| thin(CPU_TYPE_ARM64, &[le(&[LC_BUILD_VERSION, 400, 1, V11, V11, 0])])), "outside");
        // A fat slice past the end of the file.
        let mut cut = fat(&[(CPU_TYPE_ARM64, arm(V11))]);
        cut.truncate(cut.len() - 8);
        refused(&bundle_with(|| cut.clone()), "past the end");
        // A Mach-O in Resources is checked too.
        let mut entries = good_bundle();
        entries.push(file("Contents/Resources/helper.dylib", 0o644, arm(V12)));
        refused(&entries, "helper.dylib");
    }

    #[test]
    fn macos_metadata_is_refused() {
        let mut apple_double = good_bundle();
        apple_double.push(file("Contents/MacOS/._cf-desktop", 0o644, b"\0\x05\x16\x07".to_vec()));
        refused(&apple_double, "AppleDouble");

        let mut ds_store = good_bundle();
        ds_store.push(file("Contents/.DS_Store", 0o644, b"Bud1".to_vec()));
        refused(&ds_store, "Finder metadata");

        let mut xattr = good_bundle();
        xattr[5].pax = vec![("LIBARCHIVE.xattr.com.apple.provenance", b"AQIA")];
        refused(&xattr, "LIBARCHIVE.xattr.com.apple.provenance");

        let mut schily = good_bundle();
        schily[4].pax = vec![("SCHILY.xattr.com.apple.quarantine", b"0081;")];
        refused(&schily, "SCHILY.xattr.com.apple.quarantine");

        let mut global = good_bundle();
        global.insert(
            0,
            Ent {
                path: "pax_global_header".to_owned(),
                kind: Kind::GlobalPax,
                mode: 0o644,
                data: b"52 LIBARCHIVE.xattr.com.apple.FinderInfo=AAAAAAAAAA\n".to_vec(),
                pax: vec![],
            },
        );
        refused(&global, "LIBARCHIVE.xattr.com.apple.FinderInfo");

        // A harmless PAX record (a long mtime) is fine.
        let mut harmless = good_bundle();
        harmless[5].pax = vec![("mtime", b"1733500000.5")];
        audit(&harmless).unwrap();
    }

    #[test]
    fn links_and_bad_modes_are_refused() {
        let mut link = good_bundle();
        link.push(Ent {
            path: format!("{BUNDLE}/Contents/Frameworks"),
            kind: Kind::Symlink("Versions/Current"),
            mode: 0o755,
            data: vec![],
            pax: vec![],
        });
        refused(&link, "Symlink");

        let mut suid = good_bundle();
        suid[6].mode = 0o4755;
        refused(&suid, "setuid");

        let mut sgid = good_bundle();
        sgid[6].mode = 0o2755;
        refused(&sgid, "setgid");

        let mut sticky = good_bundle();
        sticky[1].mode = 0o1755;
        refused(&sticky, "sticky");

        let mut world = good_bundle();
        world[8].mode = 0o777;
        refused(&world, "world-writable");

        let mut not_exec = good_bundle();
        not_exec[7].mode = 0o644;
        refused(&not_exec, "not executable");
    }

    #[test]
    fn bundle_contents_are_required() {
        let mut no_cf4 = good_bundle();
        no_cf4.remove(7);
        refused(&no_cf4, "Contents/MacOS/cf4\" is missing");

        let mut no_plist = good_bundle();
        no_plist.remove(4);
        refused(&no_plist, "Info.plist\" is missing");

        let mut new_os = good_bundle();
        new_os[4] = file("Contents/Info.plist", 0o644, plist("13.0", "4.0.0-alpha.7"));
        refused(&new_os, "LSMinimumSystemVersion 13.0 is newer than 11.0");

        let mut other_version = good_bundle();
        other_version[4] = file("Contents/Info.plist", 0o644, plist("11.0", "4.0.0-alpha.6"));
        refused(&other_version, "CF4ReleaseVersion is 4.0.0-alpha.6");

        let mut binary_plist = good_bundle();
        binary_plist[4] = file("Contents/Info.plist", 0o644, b"bplist00\xd1\x01".to_vec());
        refused(&binary_plist, "Info.plist");

        let mut twice = good_bundle();
        let doubled = plist("11.0", "4.0.0-alpha.7")
            .replace("</dict>", "<key>LSMinimumSystemVersion</key><string>10.0</string></dict>");
        twice[4] = file("Contents/Info.plist", 0o644, doubled);
        refused(&twice, "more than once");

        let mut no_ad = good_bundle();
        no_ad.remove(9);
        refused(&no_ad, "Contents/MacOS/agent-desktop\" is missing");

        let mut no_ad_manifest = good_bundle();
        no_ad_manifest.remove(10);
        refused(&no_ad_manifest, "Contents/Resources/agent-desktop.manifest.json\" is missing");

        let mut bad_ad_sha = good_bundle();
        bad_ad_sha[10] = file(
            "Contents/Resources/agent-desktop.manifest.json",
            0o644,
            br#"{"schemaVersion":1,"cf4Reviewed":true,"macLegacySweepRemoved":true,"sha256":"0000000000000000000000000000000000000000000000000000000000000000"}"#
                .to_vec(),
        );
        refused(&bad_ad_sha, "does not match Contents/MacOS/agent-desktop");

        let mut unreviewed_ad = good_bundle();
        let sha = to_hex(&Sha256::digest(&unreviewed_ad[9].data));
        unreviewed_ad[10] = file(
            "Contents/Resources/agent-desktop.manifest.json",
            0o644,
            format!(
                "{{\"schemaVersion\":1,\"cf4Reviewed\":true,\"macLegacySweepRemoved\":false,\"sha256\":\"{sha}\"}}"
            )
            .into_bytes(),
        );
        refused(&unreviewed_ad, "macLegacySweepRemoved must be true");

        let mut stray_macos_manifest = good_bundle();
        stray_macos_manifest.push(file(
            "Contents/MacOS/agent-desktop.manifest.json",
            0o644,
            stray_macos_manifest[10].data.clone(),
        ));
        refused(&stray_macos_manifest, "must live in Contents/Resources, not Contents/MacOS");

        let mut no_notices = good_bundle();
        no_notices.remove(11);
        refused(&no_notices, "Contents/Resources/THIRD_PARTY_NOTICES.md\" is missing");
    }

    #[test]
    fn unsafe_and_stray_paths_are_refused() {
        let mut outside = good_bundle();
        outside.push(Ent {
            path: "Other.app/x".to_owned(),
            kind: Kind::File,
            mode: 0o644,
            data: b"x".to_vec(),
            pax: vec![],
        });
        refused(&outside, "is outside");

        let mut dotdot = good_bundle();
        dotdot.push(Ent {
            path: format!("{BUNDLE}/../evil"),
            kind: Kind::RawName,
            mode: 0o644,
            data: b"x".to_vec(),
            pax: vec![],
        });
        refused(&dotdot, "'..'");

        let mut absolute = good_bundle();
        absolute.push(Ent {
            path: format!("/{BUNDLE}/evil"),
            kind: Kind::RawName,
            mode: 0o644,
            data: b"x".to_vec(),
            pax: vec![],
        });
        refused(&absolute, "absolute");

        let mut backslash = good_bundle();
        backslash.push(Ent {
            path: format!("{BUNDLE}/Contents\\evil"),
            kind: Kind::RawName,
            mode: 0o644,
            data: b"x".to_vec(),
            pax: vec![],
        });
        refused(&backslash, "backslash");

        let mut case_dup = good_bundle();
        case_dup.push(file("Contents/MacOS/CF4", 0o755, arm(V11)));
        refused(&case_dup, "appears twice");

        let mut dot_prefix = good_bundle();
        dot_prefix.push(Ent {
            path: format!("./{BUNDLE}/Contents/x"),
            kind: Kind::RawName,
            mode: 0o644,
            data: b"x".to_vec(),
            pax: vec![],
        });
        refused(&dot_prefix, "'.' component");
    }

    #[test]
    fn split_file_and_asset_preserves_windows_drive_letters() {
        assert_eq!(split_file_and_asset(r"C:\Users\runner\setup.exe"), None);
        assert_eq!(split_file_and_asset("D:/tmp/setup.exe"), None);
        assert_eq!(
            split_file_and_asset(r"C:\Users\runner\raw.exe:ConsensFlow4-4.0.0-x64-setup.exe"),
            Some((r"C:\Users\runner\raw.exe", "ConsensFlow4-4.0.0-x64-setup.exe"))
        );
        assert_eq!(split_file_and_asset("/tmp/dir:1/raw.exe:asset.exe"), Some(("/tmp/dir:1/raw.exe", "asset.exe")));
        assert_eq!(split_file_and_asset("/tmp/setup.exe"), None);
    }

    #[test]
    fn check_mac_archive_cli_reads_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ConsensFlow4-4.0.0-alpha.7-macos-arm64.app.tar.gz");
        fs::write(&path, tgz(&good_bundle())).unwrap();
        let ok = run_check_mac_archive(&args(&[
            "--archive",
            &path_str(&path),
            "--arch",
            "arm64",
            "--expect-version",
            "4.0.0-alpha.7",
        ]))
        .unwrap();
        assert!(ok.contains("ok for arm64"), "{ok}");
        assert!(run_check_mac_archive(&args(&["--archive", &path_str(&path), "--arch", "ppc"])).is_err());
        assert!(run_check_mac_archive(&args(&[
            "--archive",
            &path_str(&path),
            "--arch",
            "arm64",
            "--bundle-name",
            "Other.app"
        ]))
        .unwrap_err()
        .contains("is outside"));
    }
}
