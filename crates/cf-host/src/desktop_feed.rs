//! Signed desktop update feed: schema, verification, and a pure update decision planner (`UPD-05`).
//!
//! One feed document per channel (`alpha.json`, `stable.json`, `canary.json`) is a
//! [`SignedFeedEnvelope`]: a `keyId`, a base64 Ed25519 `signature`, and the feed itself as a JSON
//! string `payload`. The signature covers `DESKTOP_FEED_DOMAIN || payload` byte for byte, so a host
//! release manifest signature can never pass as a feed.
//!
//! The order is fixed: the document's size is bounded, the envelope parsed, the signing key looked
//! up and the signature checked before a single field of the payload is parsed or believed. Only
//! then is the payload parsed and every field validated, the channel included, so a feed signed for
//! one channel cannot be replayed on another.
//!
//! [`evaluate_feed`] is pure: given a verified feed and what the running app knows about itself, it
//! says what to do (follow a move, nothing, tell the user the OS is too old, offer a manual
//! download, or install a pinned file). It does no I/O, reads no clock and no environment.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::release::{
    lookup_trusted_key, sign_with_domain, verify_with_domain, ReleaseError, TrustedKey, DESKTOP_FEED_DOMAIN,
};

/// Version of the outer [`SignedFeedEnvelope`] format.
pub const FEED_ENVELOPE_VERSION: u32 = 1;
/// Version of the signed [`DesktopFeed`] payload schema.
pub const FEED_SCHEMA_VERSION: u32 = 1;
/// The `kind` every desktop feed payload carries.
pub const FEED_KIND: &str = "cf4-desktop-feed";
/// Largest feed document accepted: 1 MiB.
pub const MAX_FEED_BYTES: u64 = 1024 * 1024;
/// Largest release notes accepted, in UTF-8 bytes: 64 KiB.
pub const MAX_NOTES_BYTES: usize = 65_536;
/// Where the per-channel feed documents are published (the `feeds` branch).
pub const DEFAULT_FEED_BASE_URL: &str = "https://raw.githubusercontent.com/ngvoicu/consensflow-4/refs/heads/feeds";
/// The only place a desktop installer download may come from by default.
pub const DEFAULT_RELEASE_DOWNLOAD_PREFIX: &str = "https://github.com/ngvoicu/consensflow-4/releases/download";
/// Release pages, built on the client from the version alone.
pub const DEFAULT_RELEASE_TAG_PREFIX: &str = "https://github.com/ngvoicu/consensflow-4/releases/tag";
/// Oldest macOS the desktop app supports unless a feed says otherwise.
pub const DEFAULT_MIN_MACOS: &str = "11.0";
/// Oldest Windows (10, 20H1) the desktop app supports unless a feed says otherwise.
pub const DEFAULT_MIN_WINDOWS: &str = "10.0.19041";

/// Longest `pubDate` accepted.
const MAX_PUB_DATE_BYTES: usize = 64;
/// Longest target name or download file name accepted.
const MAX_NAME_BYTES: usize = 255;
/// Longest URL accepted anywhere in a feed.
const MAX_URL_BYTES: usize = 2048;
/// The one origin whose default port is pinned.
const GITHUB_HOST: &str = "github.com";

#[derive(Debug, Error)]
pub enum FeedError {
    #[error("feed document is {actual} bytes, over the limit of {limit}")]
    TooLarge { actual: u64, limit: u64 },
    #[error("invalid feed JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("unsupported feed envelope version {0}")]
    UnsupportedEnvelope(u32),
    #[error("unsupported feed schema version {0}")]
    UnsupportedSchema(u32),
    #[error("feed signature rejected: {0}")]
    Signature(#[from] ReleaseError),
    #[error("feed kind {0:?} is not {FEED_KIND:?}")]
    WrongKind(String),
    #[error("feed is for channel {actual}, expected {expected}")]
    ChannelMismatch { expected: Channel, actual: Channel },
    #[error("unknown update channel {0:?}")]
    UnknownChannel(String),
    #[error("invalid version {0:?}: {1}")]
    InvalidVersion(String, String),
    #[error("channel {channel} does not admit version {version}")]
    ChannelRejectsVersion { channel: Channel, version: String },
    #[error("release notes are {actual} bytes, over the limit of {limit}")]
    NotesTooLarge { actual: usize, limit: usize },
    #[error("invalid protocol range {min}..={max}")]
    InvalidProtocol { min: u32, max: u32 },
    #[error("invalid OS version {0:?}")]
    InvalidOsVersion(String),
    #[error("invalid pubDate {0:?}")]
    InvalidPubDate(String),
    #[error("invalid target {name:?}: {reason}")]
    InvalidTarget { name: String, reason: String },
    #[error("invalid movedTo URL {0:?}")]
    InvalidMovedTo(String),
    #[error("refused download URL {url:?}: {reason}")]
    InvalidDownloadUrl { url: String, reason: String },
    #[error("invalid signing keyId {0:?}")]
    InvalidKeyId(String),
}

/// A desktop update channel; each has its own signed feed document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    Alpha,
    Stable,
    Canary,
}

impl Channel {
    pub const ALL: [Channel; 3] = [Channel::Alpha, Channel::Stable, Channel::Canary];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Alpha => "alpha",
            Self::Stable => "stable",
            Self::Canary => "canary",
        }
    }

    /// The channel's feed document name on the feeds branch.
    pub fn feed_filename(self) -> &'static str {
        match self {
            Self::Alpha => "alpha.json",
            Self::Stable => "stable.json",
            Self::Canary => "canary.json",
        }
    }

    /// The channel's feed document at [`DEFAULT_FEED_BASE_URL`].
    pub fn default_feed_url(self) -> String {
        format!("{DEFAULT_FEED_BASE_URL}/{}", self.feed_filename())
    }
}

impl fmt::Display for Channel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Channel {
    type Err = FeedError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL.into_iter().find(|c| c.as_str() == s).ok_or_else(|| FeedError::UnknownChannel(s.to_owned()))
    }
}

/// The published feed document: a signature over `DESKTOP_FEED_DOMAIN || payload`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedFeedEnvelope {
    pub envelope: u32,
    #[serde(rename = "keyId")]
    pub key_id: String,
    pub signature: String,
    /// The [`DesktopFeed`] as compact JSON text, signed byte for byte.
    pub payload: String,
}

/// Host protocol versions a release speaks, inclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtocolRange {
    pub min: u32,
    pub max: u32,
}

impl ProtocolRange {
    pub fn validate(&self) -> Result<(), FeedError> {
        if self.min >= 1 && self.min <= self.max {
            Ok(())
        } else {
            Err(FeedError::InvalidProtocol { min: self.min, max: self.max })
        }
    }
}

/// Oldest OS versions a release runs on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MinimumSystem {
    pub macos: String,
    pub windows: String,
}

impl Default for MinimumSystem {
    fn default() -> Self {
        Self { macos: DEFAULT_MIN_MACOS.to_owned(), windows: DEFAULT_MIN_WINDOWS.to_owned() }
    }
}

impl MinimumSystem {
    pub fn validate(&self) -> Result<(), FeedError> {
        parse_os_version(&self.macos)?;
        parse_os_version(&self.windows)?;
        Ok(())
    }

    /// The floor for one desktop OS.
    pub fn floor_for(&self, os: DesktopOs) -> &str {
        match os {
            DesktopOs::Macos => &self.macos,
            DesktopOs::Windows => &self.windows,
        }
    }
}

/// What a target's file is, and so how it is installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FeedTargetKind {
    /// A gzipped tar of the `.app` bundle, swapped in place.
    #[serde(rename = "macos-app-tar-gz")]
    MacosAppTarGz,
    /// An NSIS setup program, run to update.
    #[serde(rename = "windows-nsis-setup")]
    WindowsNsisSetup,
}

impl FeedTargetKind {
    /// The desktop OS this kind of file installs on.
    pub fn os(self) -> DesktopOs {
        match self {
            Self::MacosAppTarGz => DesktopOs::Macos,
            Self::WindowsNsisSetup => DesktopOs::Windows,
        }
    }
}

/// One installable file of a release, pinned by size and SHA-256.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedTarget {
    pub kind: FeedTargetKind,
    pub url: String,
    pub sha256: String,
    pub size: u64,
}

impl FeedTarget {
    fn validate(&self, name: &str) -> Result<(), FeedError> {
        let invalid = |reason: &str| FeedError::InvalidTarget { name: name.to_owned(), reason: reason.to_owned() };
        if !is_plain_name(name) {
            return Err(invalid("target name must be 1-255 characters of [A-Za-z0-9._-]"));
        }
        if self.sha256.len() != 64 || !self.sha256.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            return Err(invalid("sha256 must be 64 lowercase hex digits"));
        }
        if self.size == 0 {
            return Err(invalid("size must be greater than zero"));
        }
        Ok(())
    }
}

/// The signed feed payload: the newest release on one channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopFeed {
    pub schema: u32,
    pub kind: String,
    pub channel: Channel,
    pub version: String,
    #[serde(rename = "pubDate")]
    pub pub_date: String,
    pub notes: String,
    pub protocol: ProtocolRange,
    #[serde(rename = "minimumSystem")]
    pub minimum_system: MinimumSystem,
    #[serde(rename = "movedTo", default, skip_serializing_if = "Option::is_none")]
    pub moved_to: Option<String>,
    pub targets: BTreeMap<String, FeedTarget>,
}

impl DesktopFeed {
    /// Checks every invariant a signed feed must hold, its own channel's admission included.
    pub fn validate(&self) -> Result<(), FeedError> {
        if self.schema != FEED_SCHEMA_VERSION {
            return Err(FeedError::UnsupportedSchema(self.schema));
        }
        if self.kind != FEED_KIND {
            return Err(FeedError::WrongKind(self.kind.clone()));
        }
        let version = parse_canonical_semver(&self.version)?;
        if !channel_admits_version(self.channel, &version) {
            return Err(FeedError::ChannelRejectsVersion { channel: self.channel, version: self.version.clone() });
        }
        validate_pub_date(&self.pub_date)?;
        if self.notes.len() > MAX_NOTES_BYTES {
            return Err(FeedError::NotesTooLarge { actual: self.notes.len(), limit: MAX_NOTES_BYTES });
        }
        self.protocol.validate()?;
        self.minimum_system.validate()?;
        if let Some(url) = &self.moved_to {
            validate_moved_to(url)?;
        }
        for (name, target) in &self.targets {
            target.validate(name)?;
        }
        Ok(())
    }
}

/// Validates `feed` and signs it as a [`SignedFeedEnvelope`] under `key_id`.
pub fn sign_feed_envelope(feed: &DesktopFeed, key_id: &str, pkcs8_der: &[u8]) -> Result<SignedFeedEnvelope, FeedError> {
    if !is_plain_name(key_id) {
        return Err(FeedError::InvalidKeyId(key_id.to_owned()));
    }
    feed.validate()?;
    let payload = serde_json::to_string(feed)?;
    let signature = sign_with_domain(DESKTOP_FEED_DOMAIN, payload.as_bytes(), pkcs8_der)?;
    Ok(SignedFeedEnvelope { envelope: FEED_ENVELOPE_VERSION, key_id: key_id.to_owned(), signature, payload })
}

/// Verifies a fetched feed document and returns its payload, only if it is signed by a trusted key,
/// is for `expected_channel`, and holds every invariant of [`DesktopFeed::validate`].
pub fn verify_feed_envelope_bytes(
    bytes: &[u8],
    expected_channel: Channel,
    trusted_keys: &[TrustedKey],
) -> Result<DesktopFeed, FeedError> {
    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    if len > MAX_FEED_BYTES {
        return Err(FeedError::TooLarge { actual: len, limit: MAX_FEED_BYTES });
    }
    let envelope: SignedFeedEnvelope = serde_json::from_slice(bytes)?;
    if envelope.envelope != FEED_ENVELOPE_VERSION {
        return Err(FeedError::UnsupportedEnvelope(envelope.envelope));
    }
    let public_key = lookup_trusted_key(trusted_keys, &envelope.key_id)?;
    verify_with_domain(DESKTOP_FEED_DOMAIN, envelope.payload.as_bytes(), &envelope.signature, &public_key)?;
    // Only now is anything in the payload looked at.
    let feed: DesktopFeed = serde_json::from_str(&envelope.payload)?;
    if feed.schema != FEED_SCHEMA_VERSION {
        return Err(FeedError::UnsupportedSchema(feed.schema));
    }
    if feed.kind != FEED_KIND {
        return Err(FeedError::WrongKind(feed.kind));
    }
    if feed.channel != expected_channel {
        return Err(FeedError::ChannelMismatch { expected: expected_channel, actual: feed.channel });
    }
    feed.validate()?;
    Ok(feed)
}

/// Parses a version written exactly as semver prints it: no `v`, no whitespace, no leading zeros,
/// and no `+build` metadata.
pub fn parse_canonical_semver(raw: &str) -> Result<semver::Version, FeedError> {
    let invalid = |why: &str| FeedError::InvalidVersion(raw.to_owned(), why.to_owned());
    let version = semver::Version::parse(raw).map_err(|e| invalid(&e.to_string()))?;
    if !version.build.is_empty() {
        return Err(invalid("build metadata is not allowed"));
    }
    if version.to_string() != raw {
        return Err(invalid("not in canonical form"));
    }
    Ok(version)
}

/// Whether `channel` may carry `version`: stable and canary take only plain releases; alpha also
/// takes prereleases whose first identifier is exactly `alpha`.
pub fn channel_admits_version(channel: Channel, version: &semver::Version) -> bool {
    if !version.build.is_empty() {
        return false;
    }
    if version.pre.is_empty() {
        return true;
    }
    match channel {
        Channel::Stable | Channel::Canary => false,
        Channel::Alpha => version.pre.as_str().split('.').next() == Some("alpha"),
    }
}

/// The release page for `version`, built on the client rather than taken from a feed.
pub fn release_tag_url(version: &str) -> Result<String, FeedError> {
    let version = parse_canonical_semver(version)?;
    Ok(format!("{DEFAULT_RELEASE_TAG_PREFIX}/v{version}"))
}

/// Parses an OS version of one to three dotted parts of one to nine ASCII digits each, padded with
/// zeros to three parts.
pub fn parse_os_version(raw: &str) -> Result<Vec<u32>, FeedError> {
    let invalid = || FeedError::InvalidOsVersion(raw.to_owned());
    let mut parts = Vec::with_capacity(3);
    for part in raw.split('.') {
        if part.is_empty() || part.len() > 9 || !part.bytes().all(|b| b.is_ascii_digit()) {
            return Err(invalid());
        }
        parts.push(part.parse::<u32>().map_err(|_| invalid())?);
    }
    if parts.len() > 3 {
        return Err(invalid());
    }
    parts.resize(3, 0);
    Ok(parts)
}

/// Whether OS version `actual` is at least `floor`. Fails on either version being invalid.
pub fn os_version_meets_floor(actual: &str, floor: &str) -> Result<bool, FeedError> {
    let actual = parse_os_version(actual)?;
    let floor = parse_os_version(floor)?;
    Ok(actual.cmp(&floor) != Ordering::Less)
}

/// [`validate_release_download_url`] against [`DEFAULT_RELEASE_DOWNLOAD_PREFIX`].
pub fn validate_default_release_download_url(url: &str, version: &str) -> Result<(), FeedError> {
    validate_release_download_url(url, version, DEFAULT_RELEASE_DOWNLOAD_PREFIX)
}

/// Accepts only `{allowed_prefix}/v{version}/{file}` over HTTPS, where `file` is one plain file
/// name that names the version. No userinfo, query, fragment, encoded characters, or path tricks.
pub fn validate_release_download_url(url: &str, version: &str, allowed_prefix: &str) -> Result<(), FeedError> {
    let refuse = |reason: &str| FeedError::InvalidDownloadUrl { url: url.to_owned(), reason: reason.to_owned() };
    validate_download_prefix(allowed_prefix).map_err(|reason| refuse(&reason))?;
    let version = parse_canonical_semver(version)?.to_string();
    if url.len() > MAX_URL_BYTES {
        return Err(refuse("too long"));
    }
    if !url.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(refuse("whitespace, control or non-ASCII characters"));
    }
    if !url.starts_with("https://") {
        return Err(refuse("not HTTPS"));
    }
    if url.contains('@') {
        return Err(refuse("userinfo is not allowed"));
    }
    if url.contains('?') {
        return Err(refuse("a query is not allowed"));
    }
    if url.contains('#') {
        return Err(refuse("a fragment is not allowed"));
    }
    if url.contains('\\') {
        return Err(refuse("backslashes are not allowed"));
    }
    let file = url
        .strip_prefix(allowed_prefix)
        .and_then(|rest| rest.strip_prefix("/v"))
        .and_then(|rest| rest.strip_prefix(version.as_str()))
        .and_then(|rest| rest.strip_prefix('/'))
        .ok_or_else(|| refuse(&format!("not under {allowed_prefix}/v{version}/")))?;
    if file == "." || file == ".." || !is_plain_name(file) {
        return Err(refuse("the file must be one plain name of [A-Za-z0-9._-]"));
    }
    if !file.contains(version.as_str()) {
        return Err(refuse("the file name does not carry the version"));
    }
    Ok(())
}

fn validate_download_prefix(prefix: &str) -> Result<(), String> {
    if !prefix.bytes().all(|b| b.is_ascii_graphic()) || prefix.contains(['@', '?', '#', '\\', '%']) {
        return Err(format!("allowed prefix {prefix:?} has characters a prefix may not"));
    }
    if prefix.ends_with('/') {
        return Err(format!("allowed prefix {prefix:?} must not end with '/'"));
    }
    let parsed = reqwest::Url::parse(prefix).map_err(|e| format!("allowed prefix {prefix:?}: {e}"))?;
    if parsed.scheme() != "https" || !prefix.starts_with("https://") {
        return Err(format!("allowed prefix {prefix:?} is not HTTPS"));
    }
    let Some(host) = parsed.host_str() else {
        return Err(format!("allowed prefix {prefix:?} has no host"));
    };
    if host == GITHUB_HOST && (parsed.port().is_some() || prefix.starts_with("https://github.com:")) {
        return Err(format!("allowed prefix {prefix:?} names a port on {GITHUB_HOST}"));
    }
    Ok(())
}

fn validate_moved_to(url: &str) -> Result<(), FeedError> {
    let invalid = || FeedError::InvalidMovedTo(url.to_owned());
    if url.len() > MAX_URL_BYTES || !url.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(invalid());
    }
    if !url.starts_with("https://") || url.contains('#') || url.contains('\\') {
        return Err(invalid());
    }
    let parsed = reqwest::Url::parse(url).map_err(|_| invalid())?;
    if parsed.scheme() != "https"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.fragment().is_some()
        || parsed.host_str().is_none_or(str::is_empty)
    {
        return Err(invalid());
    }
    // `Url` forgives an empty userinfo (`https://@host`) and extra slashes (`https:///host`); the raw
    // authority must be a plain, non-empty host either way.
    let authority = url["https://".len()..].split('/').next().unwrap_or_default();
    if authority.is_empty() || authority.contains('@') {
        return Err(invalid());
    }
    Ok(())
}

fn validate_pub_date(raw: &str) -> Result<(), FeedError> {
    let ok = !raw.is_empty()
        && raw.len() <= MAX_PUB_DATE_BYTES
        && raw.bytes().all(|b| b.is_ascii_graphic() || b == b' ')
        && raw.trim() == raw;
    if ok {
        Ok(())
    } else {
        Err(FeedError::InvalidPubDate(raw.to_owned()))
    }
}

fn is_plain_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME_BYTES
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// The desktop OS the running app is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesktopOs {
    Macos,
    Windows,
}

/// Whether the host the app is attached to can keep running after the update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostCompatibility {
    /// The running host and the update share protocol `negotiated`.
    Compatible { negotiated: u32 },
    /// Their protocol ranges do not overlap: the host must be restarted on the new version.
    RequiresHostRestart { running_min: u32, running_max: u32, update_min: u32, update_max: u32 },
    /// No host is known to be running.
    Unknown,
}

impl HostCompatibility {
    /// Compares the running host's range (if any) with the update's.
    pub fn assess(running: Option<ProtocolRange>, update: ProtocolRange) -> Self {
        let Some(running) = running else {
            return Self::Unknown;
        };
        match cf_proto::host::negotiate_protocol(update.min, update.max, running.min, running.max) {
            Some(negotiated) => Self::Compatible { negotiated },
            None => Self::RequiresHostRestart {
                running_min: running.min,
                running_max: running.max,
                update_min: update.min,
                update_max: update.max,
            },
        }
    }
}

/// What the running app knows about itself when it weighs a verified feed.
#[derive(Debug, Clone, Copy)]
pub struct EvaluateFeedInput<'a> {
    pub feed: &'a DesktopFeed,
    /// The running app's version, canonical semver.
    pub current_version: &'a str,
    /// The `targets` key for this build (e.g. `darwin-aarch64`).
    pub target_name: &'a str,
    pub os: DesktopOs,
    /// The running OS version; `None` when it could not be read, which is never taken as new enough.
    pub current_os: Option<&'a str>,
    /// Whether this install can replace itself (a portable copy cannot).
    pub in_app_supported: bool,
    /// The protocol range of the host the app is attached to, if one is.
    pub running_host_protocol: Option<ProtocolRange>,
    /// Where installer downloads must come from, normally [`DEFAULT_RELEASE_DOWNLOAD_PREFIX`].
    pub release_download_prefix: &'a str,
}

/// What to do about a verified feed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FeedDecision {
    /// The feed has moved: fetch it from `url` (the caller follows one hop at most).
    Moved { url: String },
    /// Nothing newer than the running version.
    UpToDate { latest: String },
    /// A newer release exists but does not run on this OS version.
    OsTooOld {
        version: String,
        required_os: String,
        current_os: String,
        page_url: String,
        notes: String,
        pub_date: String,
    },
    /// A newer release exists but must be downloaded by hand from its page.
    ManualDownloadOnly {
        version: String,
        page_url: String,
        notes: String,
        pub_date: String,
        host_compatibility: HostCompatibility,
        reason: String,
    },
    /// A newer release can be downloaded and installed from `target`.
    Installable {
        version: String,
        target: FeedTarget,
        page_url: String,
        notes: String,
        pub_date: String,
        host_compatibility: HostCompatibility,
    },
}

/// Decides what to do about a feed. Pure: no I/O, no clock, no environment.
pub fn evaluate_feed(input: &EvaluateFeedInput<'_>) -> Result<FeedDecision, FeedError> {
    let feed = input.feed;
    feed.validate()?;
    if let Some(url) = &feed.moved_to {
        return Ok(FeedDecision::Moved { url: url.clone() });
    }
    let current = parse_canonical_semver(input.current_version)?;
    let latest = parse_canonical_semver(&feed.version)?;
    if latest <= current {
        return Ok(FeedDecision::UpToDate { latest: feed.version.clone() });
    }
    let page_url = release_tag_url(&feed.version)?;
    let required_os = feed.minimum_system.floor_for(input.os);
    let os_ok = match input.current_os {
        Some(actual) => os_version_meets_floor(actual, required_os).unwrap_or(false),
        None => false,
    };
    if !os_ok {
        return Ok(FeedDecision::OsTooOld {
            version: feed.version.clone(),
            required_os: required_os.to_owned(),
            current_os: input.current_os.unwrap_or("unknown").to_owned(),
            page_url,
            notes: feed.notes.clone(),
            pub_date: feed.pub_date.clone(),
        });
    }
    let host_compatibility = HostCompatibility::assess(input.running_host_protocol, feed.protocol);
    let manual = |reason: String| FeedDecision::ManualDownloadOnly {
        version: feed.version.clone(),
        page_url: page_url.clone(),
        notes: feed.notes.clone(),
        pub_date: feed.pub_date.clone(),
        host_compatibility,
        reason,
    };
    let Some(target) = feed.targets.get(input.target_name) else {
        return Ok(manual(format!("this release has no in-app update for {}", input.target_name)));
    };
    if !input.in_app_supported {
        return Ok(manual("this copy of ConsensFlow cannot update itself".to_owned()));
    }
    if target.kind.os() != input.os {
        return Err(FeedError::InvalidTarget {
            name: input.target_name.to_owned(),
            reason: format!("a {:?} file cannot install on {:?}", target.kind, input.os),
        });
    }
    validate_release_download_url(&target.url, &feed.version, input.release_download_prefix)?;
    Ok(FeedDecision::Installable {
        version: feed.version.clone(),
        target: target.clone(),
        page_url,
        notes: feed.notes.clone(),
        pub_date: feed.pub_date.clone(),
        host_compatibility,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::release::{generate_ed25519_keypair, sign_manifest_pkcs8};
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine as _;

    const SHA: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    struct Signer {
        pkcs8: Vec<u8>,
        keys: Vec<TrustedKey>,
    }

    impl Signer {
        fn new() -> Self {
            let (pkcs8, public) = generate_ed25519_keypair().unwrap();
            let public_key_b64: &'static str = STANDARD.encode(public).leak();
            Self { pkcs8, keys: vec![TrustedKey { id: "k1", public_key_b64 }] }
        }

        fn sign(&self, feed: &DesktopFeed) -> Vec<u8> {
            serde_json::to_vec(&sign_feed_envelope(feed, "k1", &self.pkcs8).unwrap()).unwrap()
        }

        /// Signs an arbitrary payload, bypassing `sign_feed_envelope`'s own validation.
        fn seal(&self, envelope: u32, payload: &str) -> Vec<u8> {
            let signature = sign_with_domain(DESKTOP_FEED_DOMAIN, payload.as_bytes(), &self.pkcs8).unwrap();
            let env = SignedFeedEnvelope { envelope, key_id: "k1".to_owned(), signature, payload: payload.to_owned() };
            serde_json::to_vec(&env).unwrap()
        }

        fn verify(&self, bytes: &[u8], channel: Channel) -> Result<DesktopFeed, FeedError> {
            verify_feed_envelope_bytes(bytes, channel, &self.keys)
        }
    }

    fn mac_url(version: &str) -> String {
        format!("{DEFAULT_RELEASE_DOWNLOAD_PREFIX}/v{version}/ConsensFlow_{version}_aarch64.app.tar.gz")
    }

    fn feed(channel: Channel, version: &str) -> DesktopFeed {
        let mut targets = BTreeMap::new();
        targets.insert(
            "darwin-aarch64".to_owned(),
            FeedTarget { kind: FeedTargetKind::MacosAppTarGz, url: mac_url(version), sha256: SHA.to_owned(), size: 42 },
        );
        targets.insert(
            "windows-x86_64".to_owned(),
            FeedTarget {
                kind: FeedTargetKind::WindowsNsisSetup,
                url: format!("{DEFAULT_RELEASE_DOWNLOAD_PREFIX}/v{version}/ConsensFlow_{version}_x64-setup.exe"),
                sha256: SHA.to_owned(),
                size: 43,
            },
        );
        DesktopFeed {
            schema: FEED_SCHEMA_VERSION,
            kind: FEED_KIND.to_owned(),
            channel,
            version: version.to_owned(),
            pub_date: "2026-12-07T10:00:00Z".to_owned(),
            notes: "Fixes.".to_owned(),
            protocol: ProtocolRange { min: 1, max: 2 },
            minimum_system: MinimumSystem::default(),
            moved_to: None,
            targets,
        }
    }

    fn payload_with(f: impl FnOnce(&mut serde_json::Value)) -> String {
        let mut value = serde_json::to_value(feed(Channel::Alpha, "4.0.0-alpha.7")).unwrap();
        f(&mut value);
        serde_json::to_string(&value).unwrap()
    }

    // ---- envelope ----

    #[test]
    fn envelope_round_trips() {
        let signer = Signer::new();
        let original = feed(Channel::Alpha, "4.0.0-alpha.7");
        let bytes = signer.sign(&original);
        assert_eq!(signer.verify(&bytes, Channel::Alpha).unwrap(), original);
        let env: SignedFeedEnvelope = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(env.envelope, FEED_ENVELOPE_VERSION);
        assert_eq!(env.key_id, "k1");
        assert!(String::from_utf8(bytes).unwrap().contains("\"keyId\""));
        // The payload is compact JSON with the schema's field names.
        assert!(env.payload.contains("\"pubDate\":") && env.payload.contains("\"minimumSystem\":"));
        assert!(!env.payload.contains("movedTo") && !env.payload.contains('\n'));
    }

    #[test]
    fn unknown_key_id_is_rejected() {
        let signer = Signer::new();
        let env = sign_feed_envelope(&feed(Channel::Alpha, "4.0.0"), "k9", &signer.pkcs8).unwrap();
        let err = signer.verify(&serde_json::to_vec(&env).unwrap(), Channel::Alpha).unwrap_err();
        assert!(matches!(&err, FeedError::Signature(ReleaseError::Signature(m)) if m.contains("k9")), "{err:?}");
        assert!(matches!(
            sign_feed_envelope(&feed(Channel::Alpha, "4.0.0"), "", &signer.pkcs8),
            Err(FeedError::InvalidKeyId(_))
        ));
    }

    #[test]
    fn tampered_payload_is_rejected_before_parsing() {
        let signer = Signer::new();
        let mut env = sign_feed_envelope(&feed(Channel::Alpha, "4.0.0"), "k1", &signer.pkcs8).unwrap();
        let good = env.clone();
        env.payload = env.payload.replace("Fixes.", "Fixed.");
        let err = signer.verify(&serde_json::to_vec(&env).unwrap(), Channel::Alpha).unwrap_err();
        assert!(matches!(err, FeedError::Signature(_)), "{err:?}");
        // A tampered payload that is not even JSON fails on the signature, not on parsing.
        let mut broken = good.clone();
        broken.payload.pop();
        let err = signer.verify(&serde_json::to_vec(&broken).unwrap(), Channel::Alpha).unwrap_err();
        assert!(matches!(err, FeedError::Signature(_)), "{err:?}");
        // So does a flipped signature byte.
        let mut sig = STANDARD.decode(&good.signature).unwrap();
        sig[0] ^= 1;
        let forged = SignedFeedEnvelope { signature: STANDARD.encode(sig), ..good };
        assert!(matches!(
            signer.verify(&serde_json::to_vec(&forged).unwrap(), Channel::Alpha),
            Err(FeedError::Signature(_))
        ));
    }

    #[test]
    fn plain_manifest_signature_is_rejected() {
        let signer = Signer::new();
        let mut env = sign_feed_envelope(&feed(Channel::Alpha, "4.0.0"), "k1", &signer.pkcs8).unwrap();
        env.signature = sign_manifest_pkcs8(env.payload.as_bytes(), &signer.pkcs8).unwrap();
        let err = signer.verify(&serde_json::to_vec(&env).unwrap(), Channel::Alpha).unwrap_err();
        assert!(matches!(err, FeedError::Signature(_)), "{err:?}");
    }

    #[test]
    fn signed_but_invalid_documents_are_rejected() {
        let signer = Signer::new();
        let good = serde_json::to_string(&feed(Channel::Alpha, "4.0.0-alpha.7")).unwrap();
        type Check = fn(&FeedError) -> bool;
        let cases: Vec<(&str, Vec<u8>, Check)> = vec![
            ("envelope 2", signer.seal(2, &good), |e| matches!(e, FeedError::UnsupportedEnvelope(2))),
            ("envelope 0", signer.seal(0, &good), |e| matches!(e, FeedError::UnsupportedEnvelope(0))),
            ("schema 2", signer.seal(1, &payload_with(|v| v["schema"] = 2.into())), |e| {
                matches!(e, FeedError::UnsupportedSchema(2))
            }),
            ("wrong kind", signer.seal(1, &payload_with(|v| v["kind"] = "cf4-host-manifest".into())), |e| {
                matches!(e, FeedError::WrongKind(_))
            }),
            ("beta on alpha", signer.seal(1, &payload_with(|v| v["version"] = "4.0.0-beta.1".into())), |e| {
                matches!(e, FeedError::ChannelRejectsVersion { .. })
            }),
            ("build metadata", signer.seal(1, &payload_with(|v| v["version"] = "4.0.0+build.1".into())), |e| {
                matches!(e, FeedError::InvalidVersion(..))
            }),
            ("protocol 0", signer.seal(1, &payload_with(|v| v["protocol"]["min"] = 0.into())), |e| {
                matches!(e, FeedError::InvalidProtocol { .. })
            }),
            (
                "protocol inverted",
                signer.seal(1, &payload_with(|v| v["protocol"] = serde_json::json!({"min": 3, "max": 2}))),
                |e| matches!(e, FeedError::InvalidProtocol { .. }),
            ),
            (
                "bad macos floor",
                signer.seal(1, &payload_with(|v| v["minimumSystem"]["macos"] = "eleven".into())),
                |e| matches!(e, FeedError::InvalidOsVersion(_)),
            ),
            ("empty pubDate", signer.seal(1, &payload_with(|v| v["pubDate"] = "".into())), |e| {
                matches!(e, FeedError::InvalidPubDate(_))
            }),
            ("non-ASCII pubDate", signer.seal(1, &payload_with(|v| v["pubDate"] = "2026-12-07\u{e9}".into())), |e| {
                matches!(e, FeedError::InvalidPubDate(_))
            }),
            (
                "uppercase sha",
                signer.seal(1, &payload_with(|v| v["targets"]["darwin-aarch64"]["sha256"] = SHA.to_uppercase().into())),
                |e| matches!(e, FeedError::InvalidTarget { .. }),
            ),
            (
                "short sha",
                signer.seal(1, &payload_with(|v| v["targets"]["darwin-aarch64"]["sha256"] = SHA[1..].into())),
                |e| matches!(e, FeedError::InvalidTarget { .. }),
            ),
            ("size 0", signer.seal(1, &payload_with(|v| v["targets"]["darwin-aarch64"]["size"] = 0.into())), |e| {
                matches!(e, FeedError::InvalidTarget { .. })
            }),
            (
                "http movedTo",
                signer.seal(1, &payload_with(|v| v["movedTo"] = "http://example.com/alpha.json".into())),
                |e| matches!(e, FeedError::InvalidMovedTo(_)),
            ),
            ("payload not JSON", signer.seal(1, "{"), |e| matches!(e, FeedError::Json(_))),
            ("envelope not JSON", b"not json".to_vec(), |e| matches!(e, FeedError::Json(_))),
        ];
        for (what, bytes, check) in cases {
            let err = signer.verify(&bytes, Channel::Alpha).unwrap_err();
            assert!(check(&err), "{what}: {err:?}");
        }
    }

    #[test]
    fn feed_for_another_channel_is_not_replayable() {
        let signer = Signer::new();
        let bytes = signer.sign(&feed(Channel::Canary, "4.0.0"));
        assert!(signer.verify(&bytes, Channel::Canary).is_ok());
        for other in [Channel::Stable, Channel::Alpha] {
            let err = signer.verify(&bytes, other).unwrap_err();
            assert!(
                matches!(err, FeedError::ChannelMismatch { expected, actual: Channel::Canary } if expected == other),
                "{err:?}"
            );
        }
    }

    #[test]
    fn oversized_feed_is_rejected_before_parsing() {
        let signer = Signer::new();
        let at_limit = vec![b' '; usize::try_from(MAX_FEED_BYTES).unwrap()];
        assert!(matches!(signer.verify(&at_limit, Channel::Alpha), Err(FeedError::Json(_))));
        let over = vec![b' '; usize::try_from(MAX_FEED_BYTES).unwrap() + 1];
        let err = signer.verify(&over, Channel::Alpha).unwrap_err();
        assert!(matches!(err, FeedError::TooLarge { actual, limit: MAX_FEED_BYTES } if actual == MAX_FEED_BYTES + 1));
    }

    #[test]
    fn notes_are_bounded_at_64_kib() {
        let signer = Signer::new();
        let mut ok = feed(Channel::Stable, "4.0.0");
        ok.notes = "n".repeat(MAX_NOTES_BYTES);
        assert_eq!(signer.verify(&signer.sign(&ok), Channel::Stable).unwrap().notes.len(), 65_536);
        // Multi-byte UTF-8 counts in bytes, not characters.
        let mut multibyte = ok.clone();
        multibyte.notes = "\u{e9}".repeat(MAX_NOTES_BYTES / 2);
        assert!(multibyte.validate().is_ok());
        multibyte.notes.push('n');
        assert!(matches!(multibyte.validate(), Err(FeedError::NotesTooLarge { actual: 65_537, .. })));

        let mut over = ok.clone();
        over.notes.push('n');
        let err = sign_feed_envelope(&over, "k1", &signer.pkcs8).unwrap_err();
        assert!(matches!(err, FeedError::NotesTooLarge { actual: 65_537, limit: 65_536 }), "{err:?}");
        let signed_anyway = signer.seal(1, &serde_json::to_string(&over).unwrap());
        let err = signer.verify(&signed_anyway, Channel::Stable).unwrap_err();
        assert!(matches!(err, FeedError::NotesTooLarge { actual: 65_537, .. }), "{err:?}");
    }

    // ---- versions and channels ----

    #[test]
    fn canonical_semver_and_ordering() {
        for ok in ["4.0.0", "4.0.0-alpha.7", "4.0.0-alpha", "10.20.30", "4.0.0-alpha.10"] {
            assert_eq!(parse_canonical_semver(ok).unwrap().to_string(), ok);
        }
        let v = |s| parse_canonical_semver(s).unwrap();
        assert!(v("4.0.0-alpha.10") > v("4.0.0-alpha.7"));
        assert!(v("4.0.0") > v("4.0.0-alpha.99"));
        assert!(v("4.0.1-alpha.1") > v("4.0.0"));
        for bad in [
            "v4.0.0",
            " 4.0.0",
            "4.0.0 ",
            "4.0.0\n",
            "4.0.0+build.1",
            "4.0.0-alpha.7+abc",
            "04.0.0",
            "4.00.0",
            "4.0",
            "4",
            "",
            "4.0.0-alpha.07",
        ] {
            assert!(matches!(parse_canonical_semver(bad), Err(FeedError::InvalidVersion(..))), "{bad:?}");
        }
    }

    #[test]
    fn channel_admission_matrix() {
        let cases: &[(&str, bool, bool)] = &[
            // version, alpha admits, stable/canary admit
            ("4.0.0", true, true),
            ("4.0.0-alpha.7", true, false),
            ("4.0.0-alpha", true, false),
            ("4.0.0-alpha.99.x", true, false),
            ("4.0.0-beta.1", false, false),
            ("4.0.0-rc.1", false, false),
            ("4.0.0-alpha1", false, false),
            ("4.0.0-Alpha.1", false, false),
            ("4.0.0-x.alpha", false, false),
        ];
        for &(raw, alpha, stable) in cases {
            let version = parse_canonical_semver(raw).unwrap();
            assert_eq!(channel_admits_version(Channel::Alpha, &version), alpha, "alpha {raw}");
            assert_eq!(channel_admits_version(Channel::Stable, &version), stable, "stable {raw}");
            assert_eq!(channel_admits_version(Channel::Canary, &version), stable, "canary {raw}");
        }
        let with_build = semver::Version::parse("4.0.0+abc").unwrap();
        for channel in Channel::ALL {
            assert!(!channel_admits_version(channel, &with_build));
        }
        // And through a whole feed: stable and canary refuse an alpha.
        for channel in [Channel::Stable, Channel::Canary] {
            let err = feed(channel, "4.0.0-alpha.7").validate().unwrap_err();
            assert!(matches!(err, FeedError::ChannelRejectsVersion { .. }), "{err:?}");
        }
    }

    #[test]
    fn channel_names_and_feed_urls() {
        for (channel, name) in [(Channel::Alpha, "alpha"), (Channel::Stable, "stable"), (Channel::Canary, "canary")] {
            assert_eq!(channel.to_string(), name);
            assert_eq!(name.parse::<Channel>().unwrap(), channel);
            assert_eq!(serde_json::to_string(&channel).unwrap(), format!("\"{name}\""));
            assert_eq!(channel.feed_filename(), format!("{name}.json"));
            assert_eq!(
                channel.default_feed_url(),
                format!("https://raw.githubusercontent.com/ngvoicu/consensflow-4/refs/heads/feeds/{name}.json")
            );
        }
        for bad in ["Alpha", "beta", "", " stable"] {
            assert!(matches!(bad.parse::<Channel>(), Err(FeedError::UnknownChannel(_))), "{bad:?}");
        }
    }

    #[test]
    fn release_tag_url_is_built_from_the_version() {
        assert_eq!(
            release_tag_url("4.0.0-alpha.7").unwrap(),
            "https://github.com/ngvoicu/consensflow-4/releases/tag/v4.0.0-alpha.7"
        );
        assert_eq!(release_tag_url("4.0.0").unwrap(), "https://github.com/ngvoicu/consensflow-4/releases/tag/v4.0.0");
        for bad in ["v4.0.0", "4.0.0+b", "4.0.0/../x", ""] {
            assert!(release_tag_url(bad).is_err(), "{bad:?}");
        }
    }

    // ---- URLs ----

    #[test]
    fn moved_to_must_be_plain_https() {
        for ok in ["https://example.com/feeds/alpha.json", "https://raw.githubusercontent.com/o/r/refs/heads/f/a.json"]
        {
            let mut f = feed(Channel::Alpha, "4.0.0");
            f.moved_to = Some(ok.to_owned());
            assert!(f.validate().is_ok(), "{ok}");
        }
        for bad in [
            "http://example.com/alpha.json",
            "ftp://example.com/alpha.json",
            "HTTPS://example.com/alpha.json",
            "https://user@example.com/alpha.json",
            "https://user:pw@example.com/alpha.json",
            "https://@example.com/alpha.json",
            "https://example.com/alpha.json#x",
            "https://example.com/alpha.json#",
            "https://example.com/al pha.json",
            "https://example.com/alpha.json\n",
            "https://example.com/\talpha.json",
            "https:///alpha.json",
            "https://",
            "",
        ] {
            let mut f = feed(Channel::Alpha, "4.0.0");
            f.moved_to = Some(bad.to_owned());
            assert!(matches!(f.validate(), Err(FeedError::InvalidMovedTo(_))), "{bad:?}");
        }
    }

    #[test]
    fn download_urls_are_origin_and_tag_pinned() {
        let v = "4.0.0-alpha.7";
        let base = "https://github.com/ngvoicu/consensflow-4/releases/download";
        assert!(validate_default_release_download_url(&mac_url(v), v).is_ok());
        assert!(validate_release_download_url(&format!("{base}/v{v}/ConsensFlow_{v}_x64-setup.exe"), v, base).is_ok());
        for bad in [
            format!("https://evil.example/ngvoicu/consensflow-4/releases/download/v{v}/ConsensFlow_{v}.tar.gz"),
            format!("https://github.com.evil.example/ngvoicu/consensflow-4/releases/download/v{v}/CF_{v}.tar.gz"),
            format!("https://github.com/evil/consensflow-4/releases/download/v{v}/CF_{v}.tar.gz"),
            format!("http://github.com/ngvoicu/consensflow-4/releases/download/v{v}/CF_{v}.tar.gz"),
            format!("https://github.com:444/ngvoicu/consensflow-4/releases/download/v{v}/CF_{v}.tar.gz"),
            format!("https://github.com:443/ngvoicu/consensflow-4/releases/download/v{v}/CF_{v}.tar.gz"),
            format!("https://user@github.com/ngvoicu/consensflow-4/releases/download/v{v}/CF_{v}.tar.gz"),
            format!("{base}/v{v}/CF_{v}.tar.gz?x=1"),
            format!("{base}/v{v}/CF_{v}.tar.gz#x"),
            format!("{base}/v{v}/CF_{v}@x.tar.gz"),
            format!("{base}/v{v}/.."),
            format!("{base}/v{v}/."),
            format!("{base}/v{v}/../v{v}/CF_{v}.tar.gz"),
            format!("{base}/v{v}/x%2f{v}.tar.gz"),
            format!("{base}/v{v}/sub/CF_{v}.tar.gz"),
            format!("{base}/v{v}/sub\\CF_{v}.tar.gz"),
            format!("{base}/v{v}/"),
            format!("{base}/v{v}/ConsensFlow.app.tar.gz"),
            format!("{base}/v4.0.0-alpha.6/CF_{v}.tar.gz"),
            format!("{base}/v4.0.0-alpha.6/CF_4.0.0-alpha.6.tar.gz"),
            format!("{base}/{v}/CF_{v}.tar.gz"),
            format!("{base}/v{v}/CF_{v} .tar.gz"),
            format!("{base}/v{v}/CF_{v}.tar.gz\n"),
            format!("{base}//v{v}/CF_{v}.tar.gz"),
        ] {
            let err = validate_default_release_download_url(&bad, v).unwrap_err();
            assert!(matches!(err, FeedError::InvalidDownloadUrl { .. }), "{bad:?}: {err:?}");
        }
        // The version itself must be canonical.
        assert!(matches!(
            validate_default_release_download_url(&mac_url(v), "v4.0.0"),
            Err(FeedError::InvalidVersion(..))
        ));
        // And so must the allowed prefix.
        for bad_prefix in [
            "http://github.com/ngvoicu/consensflow-4/releases/download",
            "https://github.com:444/ngvoicu/consensflow-4/releases/download",
            "https://github.com:443/ngvoicu/consensflow-4/releases/download",
            "https://u@github.com/ngvoicu/consensflow-4/releases/download",
            "https://github.com/ngvoicu/consensflow-4/releases/download/",
            "https://github.com/ngvoicu/consensflow-4/releases/download?x",
        ] {
            let url = format!("{bad_prefix}/v{v}/CF_{v}.tar.gz");
            assert!(validate_release_download_url(&url, v, bad_prefix).is_err(), "{bad_prefix:?}");
        }
    }

    // ---- OS floors ----

    #[test]
    fn os_floor_comparison_fails_closed() {
        let cases: &[(&str, &str, bool)] = &[
            ("11.0", "11.0", true),
            ("11", "11.0", true),
            ("11.0.0", "11", true),
            ("15.3.1", "11.0", true),
            ("10.15.7", "11.0", false),
            ("10.0.22631", "10.0.19041", true),
            ("10.0.19041", "10.0.19041", true),
            ("10.0.18363", "10.0.19041", false),
            ("10.0.19041", "10.0.22631", false),
        ];
        for &(actual, floor, meets) in cases {
            assert_eq!(os_version_meets_floor(actual, floor).unwrap(), meets, "{actual} vs {floor}");
        }
        assert_eq!(parse_os_version("10.15").unwrap(), vec![10, 15, 0]);
        assert_eq!(parse_os_version("999999999").unwrap(), vec![999_999_999, 0, 0]);
        for bad in [
            "",
            ".",
            "11.",
            ".11",
            "11..0",
            "1.2.3.4",
            "1234567890",
            "11.0.1234567890",
            "11.a",
            " 11",
            "+11",
            "-1",
            "\u{661}1",
        ] {
            assert!(matches!(parse_os_version(bad), Err(FeedError::InvalidOsVersion(_))), "{bad:?}");
            assert!(os_version_meets_floor(bad, "11.0").is_err(), "{bad:?}");
            assert!(os_version_meets_floor("15.0", bad).is_err(), "{bad:?}");
        }
    }

    // ---- planner ----

    fn input<'a>(f: &'a DesktopFeed, current: &'a str) -> EvaluateFeedInput<'a> {
        EvaluateFeedInput {
            feed: f,
            current_version: current,
            target_name: "darwin-aarch64",
            os: DesktopOs::Macos,
            current_os: Some("15.3.1"),
            in_app_supported: true,
            running_host_protocol: None,
            release_download_prefix: DEFAULT_RELEASE_DOWNLOAD_PREFIX,
        }
    }

    #[test]
    fn evaluate_follows_a_move_first() {
        let mut f = feed(Channel::Alpha, "4.0.0-alpha.7");
        f.moved_to = Some("https://example.com/alpha.json".to_owned());
        assert_eq!(
            evaluate_feed(&input(&f, "4.0.0-alpha.9")).unwrap(),
            FeedDecision::Moved { url: "https://example.com/alpha.json".to_owned() }
        );
    }

    #[test]
    fn evaluate_up_to_date_on_equal_or_older_feed() {
        let f = feed(Channel::Alpha, "4.0.0-alpha.7");
        for current in ["4.0.0-alpha.7", "4.0.0-alpha.10", "4.0.0"] {
            assert_eq!(
                evaluate_feed(&input(&f, current)).unwrap(),
                FeedDecision::UpToDate { latest: "4.0.0-alpha.7".to_owned() },
                "{current}"
            );
        }
        assert!(matches!(evaluate_feed(&input(&f, "v4.0.0")), Err(FeedError::InvalidVersion(..))));
    }

    #[test]
    fn evaluate_refuses_an_os_too_old_or_unknown() {
        let f = feed(Channel::Alpha, "4.0.0-alpha.7");
        let page = "https://github.com/ngvoicu/consensflow-4/releases/tag/v4.0.0-alpha.7";
        for (os, current_os, required, shown) in [
            (DesktopOs::Macos, Some("10.15.7"), "11.0", "10.15.7"),
            (DesktopOs::Macos, None, "11.0", "unknown"),
            (DesktopOs::Macos, Some("garbage"), "11.0", "garbage"),
            (DesktopOs::Macos, Some(""), "11.0", ""),
            (DesktopOs::Windows, Some("10.0.18363"), "10.0.19041", "10.0.18363"),
        ] {
            let mut i = input(&f, "4.0.0-alpha.6");
            i.os = os;
            i.current_os = current_os;
            i.target_name = if os == DesktopOs::Macos { "darwin-aarch64" } else { "windows-x86_64" };
            assert_eq!(
                evaluate_feed(&i).unwrap(),
                FeedDecision::OsTooOld {
                    version: "4.0.0-alpha.7".to_owned(),
                    required_os: required.to_owned(),
                    current_os: shown.to_owned(),
                    page_url: page.to_owned(),
                    notes: "Fixes.".to_owned(),
                    pub_date: "2026-12-07T10:00:00Z".to_owned(),
                },
                "{current_os:?}"
            );
        }
    }

    #[test]
    fn evaluate_offers_manual_download_without_a_target_or_in_app_support() {
        let f = feed(Channel::Alpha, "4.0.0-alpha.7");
        let mut missing = input(&f, "4.0.0-alpha.6");
        missing.target_name = "linux-x86_64";
        let mut portable = input(&f, "4.0.0-alpha.6");
        portable.os = DesktopOs::Windows;
        portable.current_os = Some("10.0.22631");
        portable.target_name = "windows-x86_64";
        portable.in_app_supported = false;
        portable.running_host_protocol = Some(ProtocolRange { min: 2, max: 3 });
        for (i, compat, needle) in [
            (missing, HostCompatibility::Unknown, "linux-x86_64"),
            (portable, HostCompatibility::Compatible { negotiated: 2 }, "cannot update itself"),
        ] {
            match evaluate_feed(&i).unwrap() {
                FeedDecision::ManualDownloadOnly { version, page_url, host_compatibility, reason, notes, pub_date } => {
                    assert_eq!(version, "4.0.0-alpha.7");
                    assert_eq!(page_url, "https://github.com/ngvoicu/consensflow-4/releases/tag/v4.0.0-alpha.7");
                    assert_eq!(host_compatibility, compat);
                    assert_eq!((notes.as_str(), pub_date.as_str()), ("Fixes.", "2026-12-07T10:00:00Z"));
                    assert!(reason.contains(needle), "{reason}");
                }
                other => panic!("expected ManualDownloadOnly, got {other:?}"),
            }
        }
    }

    #[test]
    fn evaluate_installable_with_host_compatibility() {
        let f = feed(Channel::Alpha, "4.0.0-alpha.7");
        for (running, expected) in [
            (Some(ProtocolRange { min: 1, max: 1 }), HostCompatibility::Compatible { negotiated: 1 }),
            (Some(ProtocolRange { min: 1, max: 5 }), HostCompatibility::Compatible { negotiated: 2 }),
            (
                Some(ProtocolRange { min: 3, max: 4 }),
                HostCompatibility::RequiresHostRestart { running_min: 3, running_max: 4, update_min: 1, update_max: 2 },
            ),
            (None, HostCompatibility::Unknown),
        ] {
            let mut i = input(&f, "4.0.0-alpha.6");
            i.running_host_protocol = running;
            assert_eq!(
                evaluate_feed(&i).unwrap(),
                FeedDecision::Installable {
                    version: "4.0.0-alpha.7".to_owned(),
                    target: f.targets["darwin-aarch64"].clone(),
                    page_url: "https://github.com/ngvoicu/consensflow-4/releases/tag/v4.0.0-alpha.7".to_owned(),
                    notes: "Fixes.".to_owned(),
                    pub_date: "2026-12-07T10:00:00Z".to_owned(),
                    host_compatibility: expected,
                },
                "{running:?}"
            );
        }
        // Windows too.
        let mut win = input(&f, "4.0.0-alpha.6");
        win.os = DesktopOs::Windows;
        win.current_os = Some("10.0.19041");
        win.target_name = "windows-x86_64";
        assert!(matches!(evaluate_feed(&win).unwrap(), FeedDecision::Installable { .. }));
    }

    #[test]
    fn evaluate_refuses_an_unpinned_or_mismatched_target() {
        let mut f = feed(Channel::Alpha, "4.0.0-alpha.7");
        let target = f.targets.get_mut("darwin-aarch64").unwrap();
        target.url = mac_url("4.0.0-alpha.7").replace("github.com", "evil.example");
        let err = evaluate_feed(&input(&f, "4.0.0-alpha.6")).unwrap_err();
        assert!(matches!(err, FeedError::InvalidDownloadUrl { .. }), "{err:?}");

        let f = feed(Channel::Alpha, "4.0.0-alpha.7");
        let mut i = input(&f, "4.0.0-alpha.6");
        i.release_download_prefix = "https://example.com/mirror";
        assert!(matches!(evaluate_feed(&i), Err(FeedError::InvalidDownloadUrl { .. })));

        // A Windows setup program offered under the macOS target name is not installed.
        let mut f = feed(Channel::Alpha, "4.0.0-alpha.7");
        let win = f.targets["windows-x86_64"].clone();
        f.targets.insert("darwin-aarch64".to_owned(), win);
        assert!(matches!(evaluate_feed(&input(&f, "4.0.0-alpha.6")), Err(FeedError::InvalidTarget { .. })));

        // An invalid feed is refused even if it skipped verification.
        let mut f = feed(Channel::Stable, "4.0.0-alpha.7");
        f.channel = Channel::Stable;
        assert!(matches!(evaluate_feed(&input(&f, "4.0.0-alpha.6")), Err(FeedError::ChannelRejectsVersion { .. })));
    }
}
