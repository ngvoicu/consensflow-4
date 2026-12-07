//! Signed host-only release archives, Ed25519 manifest signing/verification, and bundle fetching (`RM-09`).
//!
//! Enforces strict local Ed25519 signature verification (`ring`) and SHA-256 digest validation
//! before any archive is unpacked or uploaded to a remote machine. HTTP downloads use `reqwest`
//! strictly with the single `ring` `rustls` crypto provider (zero `aws-lc-rs`), HTTPS only (redirects
//! included), with timeouts and byte limits on every response.
//!
//! The order is fixed: the manifest's signature is checked before any of its fields is believed;
//! the signed manifest must name the version and target that were asked for and a single plain
//! archive file name; only then is the archive read, its size bounded and its SHA-256 compared.
//! Unpacking accepts regular files and directories only, each path once, inside the destination,
//! within an entry count and an expanded-byte budget counted from the bytes actually written.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read as _, Write as _};
use std::path::{Component, Path, PathBuf};
use std::sync::Once;
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair as _, UnparsedPublicKey, ED25519};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use thiserror::Error;

/// Default HTTPS base URL for published ConsensFlow 4 host-only release archives.
pub const DEFAULT_RELEASES_BASE_URL: &str = "https://github.com/ngvoicu/consensflow-4/releases/download";

/// Pinned Ed25519 verifying public key (base64, 32 bytes raw) for official ConsensFlow 4
/// GitHub Releases host-only archives (`RM-09`).
pub const DEFAULT_RELEASE_PUBLIC_KEY_B64: &str = "DI1k8yZadBgJWGIg38SDZUIzekpEXcqPWI7B2ZujdeQ=";

/// `keyId` of the offline spare release signing key (`REL-14`/`REL-15`).
pub const BACKUP_KEY_ID: &str = "k2";

/// Pinned offline spare Ed25519 verifying public key (base64, 32 bytes raw, `REL-14`/`REL-15`).
pub const BACKUP_RELEASE_PUBLIC_KEY_B64: &str = "oF81hz0wrPKqFyT1//9fn9MsirBuLPmOtDUEZxTXjek=";

/// One trusted Ed25519 release verifying key, named by the `keyId` a signed feed carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrustedKey {
    pub id: &'static str,
    pub public_key_b64: &'static str,
}

/// `keyId` of the currently active release signing key.
pub const DEFAULT_KEY_ID: &str = "k1";

/// Every release verifying key this build trusts (`k1` active, `k2` offline backup).
pub const DEFAULT_TRUSTED_KEYS: &[TrustedKey] = &[
    TrustedKey { id: DEFAULT_KEY_ID, public_key_b64: DEFAULT_RELEASE_PUBLIC_KEY_B64 },
    TrustedKey { id: BACKUP_KEY_ID, public_key_b64: BACKUP_RELEASE_PUBLIC_KEY_B64 },
];

/// Domain-separation prefix for desktop update feed signatures, so a host `ReleaseManifest`
/// signature can never verify as a desktop feed and vice versa.
pub const DESKTOP_FEED_DOMAIN: &[u8] = b"cf4-desktop-feed-v1\n";

/// Whole-request timeout for small feed documents (manifests, signatures, update feeds).
pub const FEED_TIMEOUT: Duration = Duration::from_secs(20);
/// Whole-request timeout for archive downloads.
pub const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);
/// Largest `manifest.json` (or feed document) accepted: 1 MiB.
pub const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
/// Largest release archive accepted: 512 MiB.
pub const MAX_ARCHIVE_BYTES: u64 = 512 * 1024 * 1024;
/// Most entries one archive may hold.
pub const MAX_ARCHIVE_ENTRIES: usize = 20_000;
/// Most bytes one archive may expand to on disk: 1 GiB.
pub const MAX_EXPANDED_BYTES: u64 = 1024 * 1024 * 1024;

/// Largest `manifest.sig` accepted (a base64 Ed25519 signature is 88 bytes).
const MAX_SIGNATURE_BYTES: u64 = 4 * 1024;
/// Largest `public.key` file accepted from a local release directory.
const MAX_PUBLIC_KEY_BYTES: u64 = 4 * 1024;
/// Redirect hops followed, every one of them HTTPS.
const MAX_REDIRECTS: usize = 10;
/// Least time between two download progress reports.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);

static RUSTLS_RING_INIT: Once = Once::new();

/// Ensures `rustls` uses strictly the `ring` crypto provider across the entire process.
#[allow(deprecated, reason = "ring is intentionally mandated as the single TLS crypto provider (no aws-lc-rs)")]
pub fn ensure_ring_tls_provider() {
    RUSTLS_RING_INIT.call_once(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

#[derive(Debug, Error)]
pub enum ReleaseError {
    #[error("unsupported remote target {os}/{arch}")]
    UnsupportedTarget { os: String, arch: String },
    #[error("release archive I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("invalid manifest JSON: {0}")]
    InvalidManifest(#[from] serde_json::Error),
    #[error("invalid Ed25519 key or signature: {0}")]
    Signature(String),
    #[error("SHA-256 digest mismatch for {what}: expected {expected}, got {actual}")]
    DigestMismatch { what: String, expected: String, actual: String },
    #[error("release download failed ({url}): {detail}")]
    Download { url: String, detail: String },
    #[error("archive format error: {0}")]
    Archive(String),
    #[error("refusing a URL that is not HTTPS: {0}")]
    InsecureUrl(String),
    #[error("{what} exceeds the limit of {limit} bytes")]
    TooLarge { what: String, limit: u64 },
    #[error("size mismatch for {what}: expected {expected} bytes, got {actual}")]
    SizeMismatch { what: String, expected: u64, actual: u64 },
    #[error("signed manifest does not match the request: {0}")]
    ManifestMismatch(String),
    #[error("invalid release name: {0}")]
    InvalidName(String),
}

/// One file recorded inside `manifest.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManifestFile {
    pub name: String,
    pub sha256: String,
    pub size: u64,
}

/// Signed release manifest (`manifest.json` + detached Ed25519 `manifest.sig`, `RM-09`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseManifest {
    pub version: String,
    pub min_protocol: u32,
    pub max_protocol: u32,
    pub target: String,
    pub archive_name: String,
    pub archive_sha256: String,
    #[serde(default)]
    pub files: Vec<ManifestFile>,
}

/// Where to obtain signed host release bundles: local dev directory (`CF4_HOST_RELEASES_DIR`)
/// or HTTPS GitHub Releases.
#[derive(Debug, Clone)]
pub enum ReleaseSource {
    LocalDir(PathBuf),
    HttpsBaseUrl(String),
}

impl ReleaseSource {
    /// Resolves `CF4_HOST_RELEASES_DIR` if set, falling back to `DEFAULT_RELEASES_BASE_URL`.
    pub fn from_env(env: &cf_base::env::Env) -> Self {
        if let Some(dir) = env.path("CF4_HOST_RELEASES_DIR").filter(|p| !p.as_os_str().is_empty()) {
            Self::LocalDir(dir)
        } else {
            Self::HttpsBaseUrl(DEFAULT_RELEASES_BASE_URL.to_owned())
        }
    }
}

/// Locally verified host archive ready to upload to a remote machine.
#[derive(Debug, Clone)]
pub struct VerifiedBundle {
    pub manifest: ReleaseManifest,
    pub manifest_bytes: Vec<u8>,
    pub signature_b64: String,
    pub archive_bytes: Vec<u8>,
}

/// Maps normalized `(os, arch)` names to ConsensFlow release target names (`RM-09`).
pub fn target_name_for(os: &str, arch: &str) -> Option<&'static str> {
    let os_norm = os.trim().to_ascii_lowercase();
    let arch_norm = arch.trim().to_ascii_lowercase();
    match (os_norm.as_str(), arch_norm.as_str()) {
        ("macos" | "darwin", "aarch64" | "arm64") => Some("darwin-arm64"),
        ("macos" | "darwin", "x86_64" | "amd64" | "x64") => Some("darwin-x64"),
        ("linux", "x86_64" | "amd64" | "x64") => Some("linux-x64"),
        ("linux", "aarch64" | "arm64") => Some("linux-arm64"),
        ("windows", "x86_64" | "amd64" | "x64") => Some("windows-x64"),
        _ => None,
    }
}

fn hex_digest(digest: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Computes lowercase hex SHA-256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex_digest(&Sha256::digest(bytes))
}

/// Computes lowercase hex SHA-256 of a file on disk.
pub fn sha256_file(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 32 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex_digest(&hasher.finalize()))
}

/// Generates a fresh Ed25519 keypair returning `(pkcs8_der, raw_32_byte_public_key)`.
pub fn generate_ed25519_keypair() -> Result<(Vec<u8>, Vec<u8>), ReleaseError> {
    let rng = SystemRandom::new();
    let pkcs8 =
        Ed25519KeyPair::generate_pkcs8(&rng).map_err(|e| ReleaseError::Signature(format!("keygen failed: {e}")))?;
    let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref())
        .map_err(|e| ReleaseError::Signature(format!("key parse failed: {e}")))?;
    Ok((pkcs8.as_ref().to_vec(), pair.public_key().as_ref().to_vec()))
}

/// Signs `manifest_bytes` with an Ed25519 PKCS#8 private key and returns base64 signature text.
pub fn sign_manifest_pkcs8(manifest_bytes: &[u8], pkcs8_der: &[u8]) -> Result<String, ReleaseError> {
    let pair = Ed25519KeyPair::from_pkcs8(pkcs8_der)
        .map_err(|e| ReleaseError::Signature(format!("invalid PKCS#8 private key: {e}")))?;
    let sig = pair.sign(manifest_bytes);
    Ok(STANDARD.encode(sig.as_ref()))
}

/// Verifies a detached base64 Ed25519 signature over `manifest_bytes` against `public_key_raw`.
pub fn verify_manifest_signature(
    manifest_bytes: &[u8],
    sig_base64: &str,
    public_key_raw: &[u8],
) -> Result<(), ReleaseError> {
    if public_key_raw.len() != 32 {
        return Err(ReleaseError::Signature(format!(
            "expected 32-byte Ed25519 public key, got {} bytes",
            public_key_raw.len()
        )));
    }
    let sig_bytes = STANDARD
        .decode(sig_base64.trim())
        .map_err(|e| ReleaseError::Signature(format!("signature is not valid base64: {e}")))?;
    let key = UnparsedPublicKey::new(&ED25519, public_key_raw);
    key.verify(manifest_bytes, &sig_bytes)
        .map_err(|_| ReleaseError::Signature("Ed25519 manifest signature verification failed".to_owned()))
}

/// Verifies a detached base64 Ed25519 signature over `manifest_bytes` against every key in
/// `public_keys_raw`, succeeding if any valid 32-byte key verifies the signature (`REL-05`).
pub fn verify_manifest_signature_any(
    manifest_bytes: &[u8],
    sig_base64: &str,
    public_keys_raw: &[Vec<u8>],
) -> Result<(), ReleaseError> {
    if public_keys_raw.is_empty() {
        return Err(ReleaseError::Signature("at least one 32-byte Ed25519 public key is required".to_owned()));
    }
    for key in public_keys_raw {
        if key.len() != 32 {
            return Err(ReleaseError::Signature(format!(
                "expected 32-byte Ed25519 public key, got {} bytes",
                key.len()
            )));
        }
    }
    let sig_bytes = STANDARD
        .decode(sig_base64.trim())
        .map_err(|e| ReleaseError::Signature(format!("signature is not valid base64: {e}")))?;
    for raw in public_keys_raw {
        let key = UnparsedPublicKey::new(&ED25519, raw);
        if key.verify(manifest_bytes, &sig_bytes).is_ok() {
            return Ok(());
        }
    }
    Err(ReleaseError::Signature("Ed25519 manifest signature verification failed".to_owned()))
}

/// Decodes every trusted Ed25519 key in `keys` into its raw 32-byte representation (`REL-05`).
pub fn decode_trusted_keys(keys: &[TrustedKey]) -> Result<Vec<Vec<u8>>, ReleaseError> {
    if keys.is_empty() {
        return Err(ReleaseError::Signature("trusted release key list is empty".to_owned()));
    }
    keys.iter().map(|k| decode_public_key_bytes(k.public_key_b64.as_bytes())).collect()
}

/// Returns the decoded raw 32-byte public key of the trusted key named `key_id`.
pub fn lookup_trusted_key(keys: &[TrustedKey], key_id: &str) -> Result<Vec<u8>, ReleaseError> {
    let key = keys
        .iter()
        .find(|k| k.id == key_id)
        .ok_or_else(|| ReleaseError::Signature(format!("unknown release signing keyId {key_id:?}")))?;
    decode_public_key_bytes(key.public_key_b64.as_bytes())
}

fn domain_message(domain: &[u8], payload: &[u8]) -> Vec<u8> {
    let mut message = Vec::with_capacity(domain.len() + payload.len());
    message.extend_from_slice(domain);
    message.extend_from_slice(payload);
    message
}

/// Signs `domain || payload` with an Ed25519 PKCS#8 private key and returns base64 signature text.
pub fn sign_with_domain(domain: &[u8], payload: &[u8], pkcs8_der: &[u8]) -> Result<String, ReleaseError> {
    sign_manifest_pkcs8(&domain_message(domain, payload), pkcs8_der)
}

/// Verifies a detached base64 Ed25519 signature over `domain || payload` against `public_key_raw`.
pub fn verify_with_domain(
    domain: &[u8],
    payload: &[u8],
    sig_base64: &str,
    public_key_raw: &[u8],
) -> Result<(), ReleaseError> {
    verify_manifest_signature(&domain_message(domain, payload), sig_base64, public_key_raw)
}

/// Verifies Ed25519 signature of `manifest_bytes`, parses [`ReleaseManifest`], and checks the
/// archive SHA-256 digest before returning the trusted manifest (`RM-09`/`RM-15`).
pub fn verify_archive_bundle(
    manifest_bytes: &[u8],
    sig_base64: &str,
    archive_bytes: &[u8],
    public_key_raw: &[u8],
) -> Result<ReleaseManifest, ReleaseError> {
    verify_manifest_signature(manifest_bytes, sig_base64, public_key_raw)?;
    let manifest: ReleaseManifest = serde_json::from_slice(manifest_bytes)?;
    verify_archive_digest(&manifest, archive_bytes)?;
    Ok(manifest)
}

fn verify_archive_digest(manifest: &ReleaseManifest, archive_bytes: &[u8]) -> Result<(), ReleaseError> {
    let actual = sha256_hex(archive_bytes);
    let expected = manifest.archive_sha256.trim().to_ascii_lowercase();
    if actual != expected {
        return Err(ReleaseError::DigestMismatch { what: manifest.archive_name.clone(), expected, actual });
    }
    Ok(())
}

/// Checks the signature against any trusted key first, then parses the manifest and holds it
/// to the request: the asked version and target, and a single plain archive file name.
fn verify_signed_manifest(
    manifest_bytes: &[u8],
    sig_b64: &str,
    public_keys_raw: &[Vec<u8>],
    version: &str,
    target: &str,
) -> Result<ReleaseManifest, ReleaseError> {
    verify_manifest_signature_any(manifest_bytes, sig_b64, public_keys_raw)?;
    let manifest: ReleaseManifest = serde_json::from_slice(manifest_bytes)?;
    if manifest.version != version {
        return Err(ReleaseError::ManifestMismatch(format!(
            "manifest is for version {:?}, {version:?} was requested",
            manifest.version
        )));
    }
    if manifest.target != target {
        return Err(ReleaseError::ManifestMismatch(format!(
            "manifest is for target {:?}, {target:?} was requested",
            manifest.target
        )));
    }
    validate_archive_name(&manifest.archive_name)?;
    Ok(manifest)
}

/// A version or target becomes a path component and a URL segment: plain characters only.
fn validate_release_token(what: &str, value: &str) -> Result<(), ReleaseError> {
    let plain = !value.is_empty()
        && value != "."
        && value != ".."
        && value.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'));
    if plain {
        Ok(())
    } else {
        Err(ReleaseError::InvalidName(format!("{what} {value:?}")))
    }
}

/// The archive name must be exactly one normal path component (no separators, no `.`/`..`).
fn validate_archive_name(name: &str) -> Result<(), ReleaseError> {
    let single = validate_safe_rel_path(name).is_ok_and(|parts| matches!(parts.as_slice(), [only] if only == name));
    if single {
        Ok(())
    } else {
        Err(ReleaseError::InvalidName(format!("archiveName must be a single file name, got {name:?}")))
    }
}

fn signature_text(bytes: Vec<u8>) -> Result<String, ReleaseError> {
    let text = String::from_utf8(bytes).map_err(|e| ReleaseError::Signature(format!("non-UTF-8 manifest.sig: {e}")))?;
    Ok(text.trim().to_owned())
}

/// Reads at most `max_bytes` from `path`, refusing a larger file (checked up front and while reading).
fn read_file_limited(path: &Path, max_bytes: u64) -> Result<Vec<u8>, ReleaseError> {
    let too_large = || ReleaseError::TooLarge { what: path.display().to_string(), limit: max_bytes };
    let file = File::open(path)?;
    let len = file.metadata()?.len();
    if len > max_bytes {
        return Err(too_large());
    }
    let mut buf = Vec::with_capacity(usize::try_from(len).unwrap_or(0));
    file.take(max_bytes.saturating_add(1)).read_to_end(&mut buf)?;
    if buf.len() as u64 > max_bytes {
        return Err(too_large());
    }
    Ok(buf)
}

/// Fetches and cryptographically verifies a host-only release bundle from `source` against a
/// single optional pinned public key.
pub async fn fetch_verified_bundle(
    source: &ReleaseSource,
    version: &str,
    target: &str,
    public_key_raw: Option<&[u8]>,
) -> Result<VerifiedBundle, ReleaseError> {
    let keys = public_key_raw.map(|k| vec![k.to_vec()]);
    fetch_verified_bundle_any_key(source, version, target, keys.as_deref()).await
}

/// Fetches and cryptographically verifies a host-only release bundle from `source`, accepting a
/// signature made by any key in `public_keys_raw` (for seamless `k1` -> `k2` rotation, `REL-05`).
pub async fn fetch_verified_bundle_any_key(
    source: &ReleaseSource,
    version: &str,
    target: &str,
    public_keys_raw: Option<&[Vec<u8>]>,
) -> Result<VerifiedBundle, ReleaseError> {
    validate_release_token("version", version)?;
    validate_release_token("target", target)?;
    match source {
        ReleaseSource::LocalDir(root) => {
            let dir = root.join(version).join(target);
            let keys: Vec<Vec<u8>> = match public_keys_raw {
                Some(ks) => ks.to_vec(),
                None => {
                    // Local dev / Candidate release directories carry their matching `public.key`
                    // (raw 32 bytes or base64-encoded 32 bytes).
                    let raw = read_file_limited(&root.join("public.key"), MAX_PUBLIC_KEY_BYTES)
                        .or_else(|_| read_file_limited(&dir.join("public.key"), MAX_PUBLIC_KEY_BYTES))?;
                    vec![decode_public_key_bytes(&raw)?]
                }
            };
            let manifest_bytes = read_file_limited(&dir.join("manifest.json"), MAX_MANIFEST_BYTES)?;
            let sig_b64 = signature_text(read_file_limited(&dir.join("manifest.sig"), MAX_SIGNATURE_BYTES)?)?;
            let manifest = verify_signed_manifest(&manifest_bytes, &sig_b64, &keys, version, target)?;
            let archive_bytes = read_file_limited(&dir.join(&manifest.archive_name), MAX_ARCHIVE_BYTES)?;
            verify_archive_digest(&manifest, &archive_bytes)?;
            Ok(VerifiedBundle { manifest, manifest_bytes, signature_b64: sig_b64, archive_bytes })
        }
        ReleaseSource::HttpsBaseUrl(base) => {
            let Some(keys) = public_keys_raw.filter(|ks| !ks.is_empty()) else {
                return Err(ReleaseError::Signature(
                    "a pinned Ed25519 release public key is required for HTTPS downloads".to_owned(),
                ));
            };
            let prefix = format!("{}/v{version}", base.trim_end_matches('/'));
            require_https(&prefix)?;
            let manifest_url = format!("{prefix}/consensflow4-host-{target}-manifest.json");
            let sig_url = format!("{prefix}/consensflow4-host-{target}-manifest.sig");
            let feed = build_https_client(FEED_TIMEOUT)?;
            let manifest_bytes = http_get_bytes_limited(&feed, &manifest_url, MAX_MANIFEST_BYTES).await?;
            let sig_b64 = signature_text(http_get_bytes_limited(&feed, &sig_url, MAX_SIGNATURE_BYTES).await?)?;
            let manifest = verify_signed_manifest(&manifest_bytes, &sig_b64, keys, version, target)?;
            let archive_url = format!("{prefix}/{}", manifest.archive_name);
            let download = build_https_client(DOWNLOAD_TIMEOUT)?;
            let archive_bytes = http_get_bytes_limited(&download, &archive_url, MAX_ARCHIVE_BYTES).await?;
            verify_archive_digest(&manifest, &archive_bytes)?;
            Ok(VerifiedBundle { manifest, manifest_bytes, signature_b64: sig_b64, archive_bytes })
        }
    }
}

/// Decodes either raw 32-byte Ed25519 public key bytes or base64 text.
pub fn decode_public_key_bytes(raw: &[u8]) -> Result<Vec<u8>, ReleaseError> {
    if raw.len() == 32 {
        return Ok(raw.to_vec());
    }
    let text = std::str::from_utf8(raw)
        .map_err(|e| ReleaseError::Signature(format!("invalid public key encoding: {e}")))?
        .trim();
    let decoded =
        STANDARD.decode(text).map_err(|e| ReleaseError::Signature(format!("invalid base64 public key: {e}")))?;
    if decoded.len() != 32 {
        return Err(ReleaseError::Signature(format!(
            "expected 32-byte Ed25519 public key, got {} bytes",
            decoded.len()
        )));
    }
    Ok(decoded)
}

// ---------------------------------------------------------------------------------------------
// HTTPS
// ---------------------------------------------------------------------------------------------

/// The HTTPS client [`build_https_client`] makes, named for callers that hold one without
/// depending on `reqwest` themselves.
pub type HttpsClient = reqwest::Client;

/// Builds the one kind of HTTP client release code uses: `ring` TLS, HTTPS only, at most
/// [`MAX_REDIRECTS`] redirects each of which must stay on HTTPS, and a whole-request `timeout`.
pub fn build_https_client(timeout: Duration) -> Result<reqwest::Client, ReleaseError> {
    https_client_builder(timeout)
        .build()
        .map_err(|e| ReleaseError::Download { url: "(HTTPS client)".to_owned(), detail: error_chain(&e) })
}

/// [`build_https_client`], trusting one more root certificate (PEM) besides the public roots:
/// for loopback HTTPS fixtures in tests, so no test ever turns certificate checks off.
pub fn build_https_client_with_extra_root_pem(
    timeout: Duration,
    root_cert_pem: &[u8],
) -> Result<reqwest::Client, ReleaseError> {
    let refused = |detail: String| ReleaseError::Download { url: "(HTTPS client)".to_owned(), detail };
    if !root_cert_pem.windows(27).any(|w| w == b"-----BEGIN CERTIFICATE-----") {
        return Err(refused("the extra root is not a PEM certificate".to_owned()));
    }
    let root = reqwest::Certificate::from_pem(root_cert_pem)
        .map_err(|e| refused(format!("invalid extra root certificate: {}", error_chain(&e))))?;
    https_client_builder(timeout).add_root_certificate(root).build().map_err(|e| refused(error_chain(&e)))
}

fn https_client_builder(timeout: Duration) -> reqwest::ClientBuilder {
    ensure_ring_tls_provider();
    let redirects = reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= MAX_REDIRECTS {
            return attempt.error(format!("more than {MAX_REDIRECTS} redirects"));
        }
        if attempt.url().scheme() != "https" {
            let refused = format!(
                "redirect to a non-HTTPS URL refused ({}://{})",
                attempt.url().scheme(),
                attempt.url().host_str().unwrap_or("")
            );
            return attempt.error(refused);
        }
        attempt.follow()
    });
    reqwest::Client::builder()
        .https_only(true)
        .redirect(redirects)
        .timeout(timeout)
        .user_agent(format!("consensflow4/{}", env!("CARGO_PKG_VERSION")))
}

fn require_https(url: &str) -> Result<reqwest::Url, ReleaseError> {
    let parsed = reqwest::Url::parse(url).map_err(|e| ReleaseError::InsecureUrl(format!("{url}: {e}")))?;
    if parsed.scheme() != "https" || parsed.host_str().is_none_or(str::is_empty) {
        return Err(ReleaseError::InsecureUrl(url.to_owned()));
    }
    Ok(parsed)
}

fn error_chain(err: &dyn std::error::Error) -> String {
    let mut detail = err.to_string();
    let mut source = err.source();
    while let Some(cause) = source {
        detail.push_str(": ");
        detail.push_str(&cause.to_string());
        source = cause.source();
    }
    detail
}

fn download_error(url: &str, err: &reqwest::Error) -> ReleaseError {
    ReleaseError::Download { url: url.to_owned(), detail: error_chain(err) }
}

/// Sends a GET to an HTTPS `url` and returns the response once its status is a success.
async fn send_ok(client: &reqwest::Client, url: &str) -> Result<reqwest::Response, ReleaseError> {
    let parsed = require_https(url)?;
    let resp = client.get(parsed).send().await.map_err(|e| download_error(url, &e))?;
    if !resp.status().is_success() {
        return Err(ReleaseError::Download { url: url.to_owned(), detail: format!("HTTP {}", resp.status()) });
    }
    if resp.url().scheme() != "https" {
        return Err(ReleaseError::InsecureUrl(format!("{url} ended at a non-HTTPS URL")));
    }
    Ok(resp)
}

/// Appends `chunk` to `body` unless that would take it past `max_bytes`.
fn append_limited(body: &mut Vec<u8>, chunk: &[u8], max_bytes: u64, what: &str) -> Result<(), ReleaseError> {
    let next = u64::try_from(body.len()).ok().and_then(|n| n.checked_add(u64::try_from(chunk.len()).ok()?));
    if next.is_none_or(|n| n > max_bytes) {
        return Err(ReleaseError::TooLarge { what: what.to_owned(), limit: max_bytes });
    }
    body.extend_from_slice(chunk);
    Ok(())
}

/// GETs an HTTPS `url` into memory, refusing a body over `max_bytes` (by `Content-Length` when
/// the server sends one, and by counting streamed chunks before buffering each one).
pub async fn http_get_bytes_limited(
    client: &reqwest::Client,
    url: &str,
    max_bytes: u64,
) -> Result<Vec<u8>, ReleaseError> {
    let mut resp = send_ok(client, url).await?;
    let announced = resp.content_length();
    if announced.is_some_and(|len| len > max_bytes) {
        return Err(ReleaseError::TooLarge { what: url.to_owned(), limit: max_bytes });
    }
    let mut body = Vec::with_capacity(usize::try_from(announced.unwrap_or(0)).unwrap_or(0));
    while let Some(chunk) = resp.chunk().await.map_err(|e| download_error(url, &e))? {
        append_limited(&mut body, &chunk, max_bytes, url)?;
    }
    Ok(body)
}

/// Longest `ETag` kept from a response; a longer (or non-printable) one is ignored.
pub const MAX_ETAG_BYTES: usize = 256;
/// Most seconds of a `Retry-After` header believed: one day.
pub const MAX_RETRY_AFTER_SECS: u64 = 24 * 3600;

/// What a conditional GET came back with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConditionalGetOutcome {
    /// `304`: the document has not changed since the `ETag` sent.
    NotModified,
    /// A `2xx` body, and the response's `ETag` if it sent a usable one.
    Ok { bytes: Vec<u8>, etag: Option<String> },
    /// `429`: asked to come back later, after `Retry-After` seconds when the server said.
    RateLimited { retry_after_secs: Option<u64> },
}

/// GETs an HTTPS `url` into memory like [`http_get_bytes_limited`], sending `If-None-Match` when
/// given one, and telling `304 Not Modified` and `429 Too Many Requests` apart from a body.
pub async fn http_get_bytes_conditional(
    client: &reqwest::Client,
    url: &str,
    if_none_match: Option<&str>,
    max_bytes: u64,
) -> Result<ConditionalGetOutcome, ReleaseError> {
    let parsed = require_https(url)?;
    let mut request = client.get(parsed);
    if let Some(etag) = if_none_match.and_then(usable_etag) {
        request = request.header(reqwest::header::IF_NONE_MATCH, etag);
    }
    let mut resp = request.send().await.map_err(|e| download_error(url, &e))?;
    if resp.url().scheme() != "https" {
        return Err(ReleaseError::InsecureUrl(format!("{url} ended at a non-HTTPS URL")));
    }
    let status = resp.status();
    if status == reqwest::StatusCode::NOT_MODIFIED {
        return Ok(ConditionalGetOutcome::NotModified);
    }
    if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        let retry_after_secs = resp
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(parse_retry_after_secs);
        return Ok(ConditionalGetOutcome::RateLimited { retry_after_secs });
    }
    if !status.is_success() {
        return Err(ReleaseError::Download { url: url.to_owned(), detail: format!("HTTP {status}") });
    }
    let etag = resp
        .headers()
        .get(reqwest::header::ETAG)
        .and_then(|v| v.to_str().ok())
        .and_then(usable_etag)
        .map(str::to_owned);
    if resp.content_length().is_some_and(|len| len > max_bytes) {
        return Err(ReleaseError::TooLarge { what: url.to_owned(), limit: max_bytes });
    }
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| download_error(url, &e))? {
        append_limited(&mut body, &chunk, max_bytes, url)?;
    }
    Ok(ConditionalGetOutcome::Ok { bytes: body, etag })
}

/// An `ETag` worth keeping and sending back: 1-256 printable ASCII bytes.
fn usable_etag(raw: &str) -> Option<&str> {
    let raw = raw.trim();
    let printable = raw.bytes().all(|b| b.is_ascii_graphic() || b == b' ');
    (!raw.is_empty() && raw.len() <= MAX_ETAG_BYTES && printable).then_some(raw)
}

/// `Retry-After` as whole seconds (the HTTP-date form is not believed), capped at one day.
fn parse_retry_after_secs(raw: &str) -> Option<u64> {
    let raw = raw.trim();
    if raw.is_empty() || raw.len() > 20 || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(raw.parse::<u64>().unwrap_or(u64::MAX).min(MAX_RETRY_AFTER_SECS))
}

/// Streams an HTTPS `url` into `dest`: through a sibling `<dest>.part`, counting the exact bytes
/// and hashing them on the way, reporting `on_progress(received, Some(expected_size))` at most every
/// 100 ms plus once on completion. The `.part` file is removed on any error (including a dropped
/// future); on a size and digest match it is renamed over `dest`. `std::fs::rename` replaces an
/// existing `dest` atomically on Unix and with `MOVEFILE_REPLACE_EXISTING` on Windows; if that
/// fails, `dest` is left as it was.
///
/// The writes are small, sequential, buffered local-file writes made on the calling task.
pub async fn http_download_verified_to_file(
    client: &reqwest::Client,
    url: &str,
    dest: &Path,
    expected_size: u64,
    expected_sha256: &str,
    max_bytes: u64,
    on_progress: impl FnMut(u64, Option<u64>),
) -> Result<(), ReleaseError> {
    require_https(url)?;
    if expected_size > max_bytes {
        return Err(ReleaseError::TooLarge { what: url.to_owned(), limit: max_bytes });
    }
    let mut resp = send_ok(client, url).await?;
    if let Some(len) = resp.content_length() {
        if len != expected_size {
            return Err(ReleaseError::SizeMismatch { what: url.to_owned(), expected: expected_size, actual: len });
        }
    }
    let mut sink = DownloadSink::create(url, dest, expected_size, max_bytes, on_progress)?;
    while let Some(chunk) = resp.chunk().await.map_err(|e| download_error(url, &e))? {
        sink.push(&chunk)?;
    }
    sink.finish(expected_sha256)
}

/// Removes its file when dropped, unless told to keep it.
struct PartFile {
    path: PathBuf,
    keep: bool,
}

impl Drop for PartFile {
    fn drop(&mut self) {
        if !self.keep {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn part_path_for(dest: &Path) -> io::Result<PathBuf> {
    let Some(name) = dest.file_name() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("download destination has no file name: {}", dest.display()),
        ));
    };
    let mut part = name.to_os_string();
    part.push(".part");
    Ok(dest.with_file_name(part))
}

/// The write side of a verified download: a `.part` file, a running SHA-256, and a byte count.
/// Field order matters: the file handle drops (closes) before the `.part` guard removes it.
struct DownloadSink<P: FnMut(u64, Option<u64>)> {
    file: Option<io::BufWriter<File>>,
    part: PartFile,
    what: String,
    dest: PathBuf,
    hasher: Sha256,
    written: u64,
    expected_size: u64,
    on_progress: P,
    last_progress: Option<Instant>,
}

impl<P: FnMut(u64, Option<u64>)> DownloadSink<P> {
    fn create(
        what: &str,
        dest: &Path,
        expected_size: u64,
        max_bytes: u64,
        on_progress: P,
    ) -> Result<Self, ReleaseError> {
        if expected_size > max_bytes {
            return Err(ReleaseError::TooLarge { what: what.to_owned(), limit: max_bytes });
        }
        let part_path = part_path_for(dest)?;
        // A stale `.part` (or a link planted there) is removed, never followed.
        match fs::remove_file(&part_path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        let file = fs::OpenOptions::new().write(true).create_new(true).open(&part_path)?;
        Ok(Self {
            file: Some(io::BufWriter::with_capacity(64 * 1024, file)),
            part: PartFile { path: part_path, keep: false },
            what: what.to_owned(),
            dest: dest.to_path_buf(),
            hasher: Sha256::new(),
            written: 0,
            expected_size,
            on_progress,
            last_progress: None,
        })
    }

    fn push(&mut self, chunk: &[u8]) -> Result<(), ReleaseError> {
        let chunk_len = u64::try_from(chunk.len()).unwrap_or(u64::MAX);
        let Some(next) = self.written.checked_add(chunk_len).filter(|n| *n <= self.expected_size) else {
            return Err(ReleaseError::SizeMismatch {
                what: self.what.clone(),
                expected: self.expected_size,
                actual: self.written.saturating_add(chunk_len),
            });
        };
        let Some(file) = self.file.as_mut() else {
            return Err(io::Error::other("download sink already finished").into());
        };
        file.write_all(chunk)?;
        self.hasher.update(chunk);
        self.written = next;
        if self.last_progress.is_none_or(|at| at.elapsed() >= PROGRESS_INTERVAL) {
            (self.on_progress)(self.written, Some(self.expected_size));
            self.last_progress = Some(Instant::now());
        }
        Ok(())
    }

    fn finish(mut self, expected_sha256: &str) -> Result<(), ReleaseError> {
        if self.written != self.expected_size {
            return Err(ReleaseError::SizeMismatch {
                what: self.what.clone(),
                expected: self.expected_size,
                actual: self.written,
            });
        }
        let Some(writer) = self.file.take() else {
            return Err(io::Error::other("download sink already finished").into());
        };
        let file = writer.into_inner().map_err(io::IntoInnerError::into_error)?;
        file.sync_all()?;
        drop(file);
        let actual = hex_digest(&std::mem::take(&mut self.hasher).finalize());
        let expected = expected_sha256.trim().to_ascii_lowercase();
        if actual != expected {
            return Err(ReleaseError::DigestMismatch { what: self.what.clone(), expected, actual });
        }
        fs::rename(&self.part.path, &self.dest)?;
        self.part.keep = true;
        (self.on_progress)(self.written, Some(self.expected_size));
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------------
// Unpacking
// ---------------------------------------------------------------------------------------------

/// Unpacks a verified `.tar.gz` or `.zip` host archive safely into `dest_dir` (see
/// [`unpack_tar_gz_safely`] for what is refused) and validates each file against `manifest.files`.
pub fn unpack_verified_archive(bundle: &VerifiedBundle, dest_dir: &Path) -> Result<(), ReleaseError> {
    validate_archive_name(&bundle.manifest.archive_name)?;
    let name = &bundle.manifest.archive_name;
    if name.ends_with(".tar.gz") {
        unpack_tar_gz_safely(io::Cursor::new(&bundle.archive_bytes), dest_dir, None)?;
    } else if name.ends_with(".zip") {
        unpack_zip_safely(io::Cursor::new(bundle.archive_bytes.as_slice()), dest_dir, None)?;
    } else {
        return Err(ReleaseError::Archive(format!("unsupported archive format: {name}")));
    }

    // Verify every unpacked file digest listed in manifest.files.
    for file in &bundle.manifest.files {
        let parts = validate_safe_rel_path(&file.name)?;
        if parts.is_empty() {
            return Err(ReleaseError::Archive(format!("empty manifest file name: {:?}", file.name)));
        }
        let path = dest_dir.join(parts.iter().collect::<PathBuf>());
        let actual = sha256_file(&path)?;
        let expected = file.sha256.trim().to_ascii_lowercase();
        if actual != expected {
            return Err(ReleaseError::DigestMismatch { what: file.name.clone(), expected, actual });
        }
    }
    fs::write(dest_dir.join("manifest.json"), &bundle.manifest_bytes)?;
    fs::write(dest_dir.join("manifest.sig"), format!("{}\n", bundle.signature_b64))?;
    Ok(())
}

/// Splits an archive entry name into its normal components, refusing absolute paths, `..`, root
/// or drive prefixes, backslashes, NUL, `:` (drive letters, NTFS streams) and non-UTF-8 parts.
/// `.` components are dropped; an empty result means "the archive root itself".
fn validate_safe_rel_path(name: &str) -> Result<Vec<String>, ReleaseError> {
    let refuse = |why: &str| Err(ReleaseError::Archive(format!("{why} archive entry refused: {name:?}")));
    if name.contains('\\') {
        return refuse("backslash in");
    }
    if name.contains('\0') {
        return refuse("NUL in");
    }
    let mut parts = Vec::new();
    for comp in Path::new(name).components() {
        match comp {
            Component::Normal(part) => {
                let Some(part) = part.to_str() else {
                    return refuse("non-UTF-8");
                };
                if part.contains(':') {
                    return refuse("':' in");
                }
                parts.push(part.to_owned());
            }
            Component::CurDir => {}
            Component::ParentDir => return refuse("path traversal"),
            Component::RootDir | Component::Prefix(_) => return refuse("absolute"),
        }
    }
    Ok(parts)
}

#[derive(Debug, Clone, Copy)]
struct UnpackLimits {
    max_entries: usize,
    max_expanded_bytes: u64,
}

const DEFAULT_UNPACK_LIMITS: UnpackLimits =
    UnpackLimits { max_entries: MAX_ARCHIVE_ENTRIES, max_expanded_bytes: MAX_EXPANDED_BYTES };

impl UnpackLimits {
    /// Bound on the whole decompressed tar stream: file data plus generous header room. A backstop
    /// for bytes no entry accounts for (long-name and PAX records, skipped data).
    fn stream_cap(self) -> u64 {
        let entries = u64::try_from(self.max_entries).unwrap_or(u64::MAX);
        self.max_expanded_bytes.saturating_add(entries.saturating_mul(8 * 1024)).saturating_add(1024 * 1024)
    }
}

/// Fails a read once more than `remaining` bytes have come through.
struct CappedReader<R> {
    inner: R,
    remaining: u64,
}

impl<R: io::Read> io::Read for CappedReader<R> {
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

/// What one archive has used so far, and where it may write.
struct UnpackState<'a> {
    dest_dir: &'a Path,
    real_dest: PathBuf,
    expected_root: Option<&'a str>,
    limits: UnpackLimits,
    entries: usize,
    expanded: u64,
    seen: HashSet<String>,
}

impl<'a> UnpackState<'a> {
    fn new(dest_dir: &'a Path, expected_root: Option<&'a str>, limits: UnpackLimits) -> Result<Self, ReleaseError> {
        fs::create_dir_all(dest_dir)?;
        let real_dest = fs::canonicalize(dest_dir)?;
        Ok(Self { dest_dir, real_dest, expected_root, limits, entries: 0, expanded: 0, seen: HashSet::new() })
    }

    fn count_entry(&mut self) -> Result<(), ReleaseError> {
        self.entries = self.entries.saturating_add(1);
        if self.entries > self.limits.max_entries {
            return Err(ReleaseError::Archive(format!("archive has more than {} entries", self.limits.max_entries)));
        }
        Ok(())
    }

    /// Validates `name` and returns where it goes, or `None` for the archive root (`./`), which
    /// only a directory entry may name.
    fn admit(&mut self, name: &str, is_dir: bool) -> Result<Option<PathBuf>, ReleaseError> {
        let parts = validate_safe_rel_path(name)?;
        let Some(first) = parts.first() else {
            return if is_dir {
                Ok(None)
            } else {
                Err(ReleaseError::Archive(format!("file entry without a name refused: {name:?}")))
            };
        };
        if let Some(root) = self.expected_root {
            if first != root {
                return Err(ReleaseError::Archive(format!("entry {name:?} is outside the expected root {root:?}")));
            }
        }
        // Lowercased: on case-insensitive file systems `A` and `a` are the same file.
        if !self.seen.insert(parts.join("/").to_lowercase()) {
            return Err(ReleaseError::Archive(format!("duplicate archive entry refused: {name:?}")));
        }
        Ok(Some(self.dest_dir.join(parts.iter().collect::<PathBuf>())))
    }

    /// Creates `dir` and checks that, links resolved, it is still inside the destination.
    fn make_dir(&self, dir: &Path) -> Result<(), ReleaseError> {
        fs::create_dir_all(dir)?;
        if !fs::canonicalize(dir)?.starts_with(&self.real_dest) {
            return Err(ReleaseError::Archive(format!(
                "archive entry escapes the destination through an existing link: {}",
                dir.display()
            )));
        }
        Ok(())
    }

    /// Writes one regular file from `reader`, counting the bytes actually written against the
    /// expanded-byte budget, and applies `mode` masked to `0o777` (no setuid/setgid/sticky).
    fn write_file(&mut self, reader: &mut impl io::Read, path: &Path, mode: Option<u32>) -> Result<(), ReleaseError> {
        if let Some(parent) = path.parent() {
            self.make_dir(parent)?;
        }
        // An existing leaf is replaced, never written through (a link there is removed, not followed).
        match fs::symlink_metadata(path) {
            Ok(meta) if meta.is_dir() => {
                return Err(ReleaseError::Archive(format!("file entry would replace a directory: {}", path.display())));
            }
            Ok(_) => fs::remove_file(path)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        let mut out = fs::OpenOptions::new().write(true).create_new(true).open(path)?;
        let remaining = self.limits.max_expanded_bytes.saturating_sub(self.expanded);
        let copied = io::copy(&mut reader.take(remaining.saturating_add(1)), &mut out)?;
        drop(out);
        self.expanded = self.expanded.saturating_add(copied);
        if self.expanded > self.limits.max_expanded_bytes {
            return Err(ReleaseError::TooLarge {
                what: "expanded archive contents".to_owned(),
                limit: self.limits.max_expanded_bytes,
            });
        }
        apply_mode(path, mode)?;
        Ok(())
    }
}

#[cfg(unix)]
fn apply_mode(path: &Path, mode: Option<u32>) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    match mode {
        Some(mode) => fs::set_permissions(path, fs::Permissions::from_mode(mode & 0o777)),
        None => Ok(()),
    }
}

#[cfg(not(unix))]
fn apply_mode(_path: &Path, _mode: Option<u32>) -> io::Result<()> {
    Ok(())
}

/// Unpacks a gzip-compressed tar stream into `dest_dir` (created if missing). Refuses: any entry
/// type other than regular file or directory (symlinks, hard links, FIFOs, devices, sparse files),
/// unsafe paths (absolute, `..`, prefixes, backslashes), a path given twice, an entry whose first
/// component is not `expected_root` (when given), more than [`MAX_ARCHIVE_ENTRIES`] entries, and
/// more than [`MAX_EXPANDED_BYTES`] actually written. GNU long names and PAX records are read by
/// `tar::Archive::entries()` itself; a PAX global header is metadata and is skipped (but counted).
/// On error `dest_dir` may hold part of the archive: unpack into a fresh staging directory.
pub fn unpack_tar_gz_safely(
    reader: impl io::Read,
    dest_dir: &Path,
    expected_root: Option<&str>,
) -> Result<(), ReleaseError> {
    unpack_tar_gz_with_limits(reader, dest_dir, expected_root, DEFAULT_UNPACK_LIMITS)
}

fn unpack_tar_gz_with_limits(
    reader: impl io::Read,
    dest_dir: &Path,
    expected_root: Option<&str>,
    limits: UnpackLimits,
) -> Result<(), ReleaseError> {
    let mut state = UnpackState::new(dest_dir, expected_root, limits)?;
    let stream = CappedReader { inner: flate2::read::GzDecoder::new(reader), remaining: limits.stream_cap() };
    let mut archive = tar::Archive::new(stream);
    for entry in archive.entries()? {
        let mut entry = entry?;
        state.count_entry()?;
        let kind = entry.header().entry_type();
        if kind == tar::EntryType::XGlobalHeader {
            continue;
        }
        let name_bytes = entry.path_bytes().into_owned();
        let name = std::str::from_utf8(&name_bytes)
            .map_err(|_| ReleaseError::Archive("non-UTF-8 tar entry name refused".to_owned()))?;
        match kind {
            tar::EntryType::Directory => {
                if entry.header().entry_size()? != 0 {
                    return Err(ReleaseError::Archive(format!("directory entry with data refused: {name:?}")));
                }
                if let Some(path) = state.admit(name, true)? {
                    state.make_dir(&path)?;
                }
            }
            tar::EntryType::Regular => {
                let Some(path) = state.admit(name, false)? else {
                    return Err(ReleaseError::Archive(format!("file entry without a name refused: {name:?}")));
                };
                let mode = entry.header().mode().ok();
                state.write_file(&mut entry, &path, mode)?;
            }
            other => {
                return Err(ReleaseError::Archive(format!(
                    "tar entry {name:?} of type {other:?} refused (only regular files and directories)"
                )));
            }
        }
    }
    Ok(())
}

/// Unpacks a zip archive into `dest_dir` with the same rules as [`unpack_tar_gz_safely`]:
/// symlinks (Unix mode `0o120000`) and other special files, unsafe or duplicate paths, entries
/// outside `expected_root`, too many entries and too many bytes written are refused.
pub fn unpack_zip_safely(
    reader: impl io::Read + io::Seek,
    dest_dir: &Path,
    expected_root: Option<&str>,
) -> Result<(), ReleaseError> {
    unpack_zip_with_limits(reader, dest_dir, expected_root, DEFAULT_UNPACK_LIMITS)
}

const S_IFMT: u32 = 0o170_000;
const S_IFDIR: u32 = 0o040_000;
const S_IFREG: u32 = 0o100_000;
const S_IFLNK: u32 = 0o120_000;

/// Counts the central-directory file headers starting at `cd_start` (stopping after `max + 1`).
fn count_zip_central_headers<R: io::Read + io::Seek>(
    reader: &mut R,
    cd_start: u64,
    max: usize,
) -> Result<usize, ReleaseError> {
    const CENTRAL_HEADER_SIG: [u8; 4] = [0x50, 0x4b, 0x01, 0x02];
    reader.seek(io::SeekFrom::Start(cd_start))?;
    let mut count = 0usize;
    let mut header = [0u8; 46];
    while count <= max {
        match reader.read_exact(&mut header) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(e.into()),
        }
        if header[..4] != CENTRAL_HEADER_SIG {
            break;
        }
        let name_len = u16::from_le_bytes([header[28], header[29]]);
        let extra_len = u16::from_le_bytes([header[30], header[31]]);
        let comment_len = u16::from_le_bytes([header[32], header[33]]);
        let skip = i64::from(name_len) + i64::from(extra_len) + i64::from(comment_len);
        reader.seek(io::SeekFrom::Current(skip))?;
        count += 1;
    }
    Ok(count)
}

fn unpack_zip_with_limits(
    reader: impl io::Read + io::Seek,
    dest_dir: &Path,
    expected_root: Option<&str>,
    limits: UnpackLimits,
) -> Result<(), ReleaseError> {
    let zip_err = |e: zip::result::ZipError| ReleaseError::Archive(e.to_string());
    let mut state = UnpackState::new(dest_dir, expected_root, limits)?;
    let archive = zip::ZipArchive::new(reader).map_err(zip_err)?;
    // `zip::ZipArchive` keys entries by name and keeps one of two that share it, so the
    // central directory is counted directly: more headers than names means a duplicate.
    let names = archive.len();
    let cd_start = archive.central_directory_start();
    let mut reader = archive.into_inner();
    let headers = count_zip_central_headers(&mut reader, cd_start, limits.max_entries)?;
    if headers > limits.max_entries {
        return Err(ReleaseError::Archive(format!("archive has more than {} entries", limits.max_entries)));
    }
    if headers != names {
        return Err(ReleaseError::Archive(format!(
            "duplicate archive entry refused: the zip lists {headers} entries under {names} distinct names"
        )));
    }
    let mut archive = zip::ZipArchive::new(reader).map_err(zip_err)?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(zip_err)?;
        state.count_entry()?;
        let name = entry.name().to_owned();
        let mode = entry.unix_mode();
        let file_type = mode.map(|m| m & S_IFMT).filter(|t| *t != 0);
        if file_type == Some(S_IFLNK) {
            return Err(ReleaseError::Archive(format!("zip symlink entry refused: {name:?}")));
        }
        if entry.is_dir() {
            if file_type.is_some_and(|t| t != S_IFDIR) {
                return Err(ReleaseError::Archive(format!("zip entry {name:?} of a special file type refused")));
            }
            if let Some(path) = state.admit(&name, true)? {
                state.make_dir(&path)?;
            }
        } else {
            if file_type.is_some_and(|t| t != S_IFREG) {
                return Err(ReleaseError::Archive(format!("zip entry {name:?} of a special file type refused")));
            }
            let Some(path) = state.admit(&name, false)? else {
                return Err(ReleaseError::Archive(format!("file entry without a name refused: {name:?}")));
            };
            if entry.enclosed_name().is_none() {
                return Err(ReleaseError::Archive(format!("unsafe zip path refused: {name:?}")));
            }
            state.write_file(&mut entry, &path, mode)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ed25519_sign_verify_and_tamper_rejection() {
        let (pkcs8, pubkey) = generate_ed25519_keypair().unwrap();
        let archive_bytes = b"fake-host-archive-bytes";
        let manifest = ReleaseManifest {
            version: "4.0.0-alpha.2".into(),
            min_protocol: 15,
            max_protocol: 15,
            target: "linux-x64".into(),
            archive_name: "consensflow4-host-linux-x64.tar.gz".into(),
            archive_sha256: sha256_hex(archive_bytes),
            files: vec![],
        };
        let manifest_bytes = serde_json::to_vec_pretty(&manifest).unwrap();
        let sig = sign_manifest_pkcs8(&manifest_bytes, &pkcs8).unwrap();

        // Valid signature + matching SHA-256 passes.
        let verified = verify_archive_bundle(&manifest_bytes, &sig, archive_bytes, &pubkey).unwrap();
        assert_eq!(verified, manifest);

        // Tampered archive fails SHA-256 check.
        let err = verify_archive_bundle(&manifest_bytes, &sig, b"tampered-bytes", &pubkey).unwrap_err();
        assert!(matches!(err, ReleaseError::DigestMismatch { .. }), "{err:?}");

        // Tampered manifest fails Ed25519 signature check.
        let mut tampered_manifest = manifest_bytes.clone();
        tampered_manifest.push(b' ');
        let err = verify_archive_bundle(&tampered_manifest, &sig, archive_bytes, &pubkey).unwrap_err();
        assert!(matches!(err, ReleaseError::Signature(_)), "{err:?}");

        // Wrong public key fails Ed25519 signature check.
        let (_, other_pub) = generate_ed25519_keypair().unwrap();
        let err = verify_archive_bundle(&manifest_bytes, &sig, archive_bytes, &other_pub).unwrap_err();
        assert!(matches!(err, ReleaseError::Signature(_)), "{err:?}");
    }

    #[tokio::test]
    async fn fetch_and_unpack_local_tar_gz_bundle_verifies_every_file() {
        let tmp = tempfile::tempdir().unwrap();
        let (pkcs8, pubkey) = generate_ed25519_keypair().unwrap();
        std::fs::write(tmp.path().join("public.key"), STANDARD.encode(&pubkey)).unwrap();

        let target_dir = tmp.path().join("4.0.0-alpha.2").join("linux-x64");
        std::fs::create_dir_all(&target_dir).unwrap();

        let bin_bytes = b"#!/bin/sh\necho cf-host\n";
        let archive_path = target_dir.join("consensflow4-host-linux-x64.tar.gz");
        {
            let file = std::fs::File::create(&archive_path).unwrap();
            let enc = flate2::write::GzEncoder::new(file, flate2::Compression::default());
            let mut tar = tar::Builder::new(enc);
            let mut header = tar::Header::new_gnu();
            header.set_size(bin_bytes.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            tar.append_data(&mut header, "cf-host", &bin_bytes[..]).unwrap();
            tar.finish().unwrap();
        }
        let archive_bytes = std::fs::read(&archive_path).unwrap();
        let manifest = ReleaseManifest {
            version: "4.0.0-alpha.2".into(),
            min_protocol: 15,
            max_protocol: 15,
            target: "linux-x64".into(),
            archive_name: "consensflow4-host-linux-x64.tar.gz".into(),
            archive_sha256: sha256_hex(&archive_bytes),
            files: vec![ManifestFile {
                name: "cf-host".into(),
                sha256: sha256_hex(bin_bytes),
                size: bin_bytes.len() as u64,
            }],
        };
        let manifest_bytes = serde_json::to_vec_pretty(&manifest).unwrap();
        let sig = sign_manifest_pkcs8(&manifest_bytes, &pkcs8).unwrap();
        std::fs::write(target_dir.join("manifest.json"), &manifest_bytes).unwrap();
        std::fs::write(target_dir.join("manifest.sig"), &sig).unwrap();

        let bundle = fetch_verified_bundle(
            &ReleaseSource::LocalDir(tmp.path().to_path_buf()),
            "4.0.0-alpha.2",
            "linux-x64",
            None,
        )
        .await
        .unwrap();
        let dest = tmp.path().join("unpacked");
        unpack_verified_archive(&bundle, &dest).unwrap();
        assert_eq!(std::fs::read(dest.join("cf-host")).unwrap(), bin_bytes);
    }

    #[test]
    fn lookup_trusted_key_finds_default_k1() {
        let key = lookup_trusted_key(DEFAULT_TRUSTED_KEYS, DEFAULT_KEY_ID).unwrap();
        assert_eq!(key.len(), 32);
        assert_eq!(key, STANDARD.decode(DEFAULT_RELEASE_PUBLIC_KEY_B64).unwrap());
    }

    #[test]
    fn lookup_trusted_key_finds_k1_and_backup_k2_and_rejects_unknown() {
        let k1 = lookup_trusted_key(DEFAULT_TRUSTED_KEYS, DEFAULT_KEY_ID).unwrap();
        let k2 = lookup_trusted_key(DEFAULT_TRUSTED_KEYS, BACKUP_KEY_ID).unwrap();
        assert_eq!(k1, STANDARD.decode(DEFAULT_RELEASE_PUBLIC_KEY_B64).unwrap());
        assert_eq!(k2, STANDARD.decode(BACKUP_RELEASE_PUBLIC_KEY_B64).unwrap());
        assert_ne!(k1, k2);
        let decoded = decode_trusted_keys(DEFAULT_TRUSTED_KEYS).unwrap();
        assert_eq!(decoded, vec![k1, k2]);
        let err = lookup_trusted_key(DEFAULT_TRUSTED_KEYS, "k9").unwrap_err();
        assert!(matches!(&err, ReleaseError::Signature(m) if m.contains("k9")), "{err:?}");
    }

    #[test]
    fn verify_manifest_signature_any_supports_rotation_and_rejects_unknown() {
        let (sk1, pk1) = generate_ed25519_keypair().unwrap();
        let (sk2, pk2) = generate_ed25519_keypair().unwrap();
        let (sk3, _pk3) = generate_ed25519_keypair().unwrap();
        let trusted = vec![pk1, pk2];
        let payload = br#"{"version":"4.0.0","target":"linux-x64"}"#;
        let sig1 = sign_manifest_pkcs8(payload, &sk1).unwrap();
        let sig2 = sign_manifest_pkcs8(payload, &sk2).unwrap();
        let sig3 = sign_manifest_pkcs8(payload, &sk3).unwrap();
        assert!(verify_manifest_signature_any(payload, &sig1, &trusted).is_ok());
        assert!(verify_manifest_signature_any(payload, &sig2, &trusted).is_ok());
        assert!(verify_manifest_signature_any(payload, &sig3, &trusted).is_err());
        assert!(verify_manifest_signature_any(b"tampered", &sig2, &trusted).is_err());
        assert!(verify_manifest_signature_any(payload, &sig1, &[]).is_err());
        assert!(verify_manifest_signature_any(payload, &sig1, &[vec![0u8; 31]]).is_err());
    }

    #[test]
    fn domain_signature_round_trips() {
        let (pkcs8, public) = generate_ed25519_keypair().unwrap();
        let payload = br#"{"version":"4.0.0"}"#;
        let sig = sign_with_domain(DESKTOP_FEED_DOMAIN, payload, &pkcs8).unwrap();
        verify_with_domain(DESKTOP_FEED_DOMAIN, payload, &sig, &public).unwrap();
    }

    #[test]
    fn domain_signature_rejects_cross_domain_use() {
        let (pkcs8, public) = generate_ed25519_keypair().unwrap();
        let payload = br#"{"version":"4.0.0"}"#;
        // A plain host-manifest signature (no domain) must not verify as a desktop feed.
        let plain = sign_manifest_pkcs8(payload, &pkcs8).unwrap();
        let err = verify_with_domain(DESKTOP_FEED_DOMAIN, payload, &plain, &public).unwrap_err();
        assert!(matches!(err, ReleaseError::Signature(_)), "{err:?}");
        // A signature under another domain must not verify either.
        let other = sign_with_domain(b"cf4-host-manifest-v1\n", payload, &pkcs8).unwrap();
        assert!(verify_with_domain(DESKTOP_FEED_DOMAIN, payload, &other, &public).is_err());
        // And a desktop-feed signature must not verify as a plain host manifest.
        let feed = sign_with_domain(DESKTOP_FEED_DOMAIN, payload, &pkcs8).unwrap();
        assert!(verify_manifest_signature(payload, &feed, &public).is_err());
    }

    #[test]
    fn domain_signature_rejects_tampered_payload() {
        let (pkcs8, public) = generate_ed25519_keypair().unwrap();
        let mut payload = br#"{"version":"4.0.0"}"#.to_vec();
        let sig = sign_with_domain(DESKTOP_FEED_DOMAIN, &payload, &pkcs8).unwrap();
        payload[3] ^= 0x01;
        let err = verify_with_domain(DESKTOP_FEED_DOMAIN, &payload, &sig, &public).unwrap_err();
        assert!(matches!(err, ReleaseError::Signature(_)), "{err:?}");
    }

    #[test]
    fn default_release_public_key_decodes_to_32_ed25519_bytes() {
        let key = decode_public_key_bytes(DEFAULT_RELEASE_PUBLIC_KEY_B64.as_bytes()).unwrap();
        assert_eq!(key.len(), 32);
    }

    #[test]
    fn target_name_maps_supported_os_arch_pairs() {
        assert_eq!(target_name_for("macos", "aarch64"), Some("darwin-arm64"));
        assert_eq!(target_name_for("Darwin", "x86_64"), Some("darwin-x64"));
        assert_eq!(target_name_for("linux", "amd64"), Some("linux-x64"));
        assert_eq!(target_name_for("linux", "aarch64"), Some("linux-arm64"));
        assert_eq!(target_name_for("Windows", "AMD64"), Some("windows-x64"));
        assert_eq!(target_name_for("freebsd", "x86_64"), None);
    }

    // -----------------------------------------------------------------------------------------
    // fetch_verified_bundle: signature first, then version / target / archive name.
    // -----------------------------------------------------------------------------------------

    struct LocalRelease {
        tmp: tempfile::TempDir,
        pkcs8: Vec<u8>,
    }

    impl LocalRelease {
        fn new() -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let (pkcs8, pubkey) = generate_ed25519_keypair().unwrap();
            std::fs::write(tmp.path().join("public.key"), STANDARD.encode(&pubkey)).unwrap();
            Self { tmp, pkcs8 }
        }

        fn source(&self) -> ReleaseSource {
            ReleaseSource::LocalDir(self.tmp.path().to_path_buf())
        }

        /// Writes `manifest` (signed with this release's key unless `sig` is given) and the
        /// archive bytes under `<root>/<dir_version>/<dir_target>/`.
        fn write(&self, dir_version: &str, dir_target: &str, manifest: &ReleaseManifest, sig: Option<&str>) {
            let dir = self.tmp.path().join(dir_version).join(dir_target);
            std::fs::create_dir_all(&dir).unwrap();
            let bytes = serde_json::to_vec_pretty(manifest).unwrap();
            let sig = match sig {
                Some(s) => s.to_owned(),
                None => sign_manifest_pkcs8(&bytes, &self.pkcs8).unwrap(),
            };
            std::fs::write(dir.join("manifest.json"), &bytes).unwrap();
            std::fs::write(dir.join("manifest.sig"), sig).unwrap();
        }
    }

    fn manifest_for(version: &str, target: &str, archive_name: &str, archive: &[u8]) -> ReleaseManifest {
        ReleaseManifest {
            version: version.into(),
            min_protocol: 15,
            max_protocol: 15,
            target: target.into(),
            archive_name: archive_name.into(),
            archive_sha256: sha256_hex(archive),
            files: vec![],
        }
    }

    #[tokio::test]
    async fn local_dir_rejects_signed_manifest_for_another_version() {
        let rel = LocalRelease::new();
        let archive = b"archive";
        // A genuine, signed alpha.1 manifest placed where alpha.2 is looked up (a rollback).
        rel.write("4.0.0-alpha.2", "linux-x64", &manifest_for("4.0.0-alpha.1", "linux-x64", "a.tar.gz", archive), None);
        std::fs::write(rel.tmp.path().join("4.0.0-alpha.2/linux-x64/a.tar.gz"), archive).unwrap();
        let err = fetch_verified_bundle(&rel.source(), "4.0.0-alpha.2", "linux-x64", None).await.unwrap_err();
        assert!(matches!(err, ReleaseError::ManifestMismatch(ref m) if m.contains("version")), "{err:?}");
    }

    #[tokio::test]
    async fn local_dir_rejects_signed_manifest_for_another_target() {
        let rel = LocalRelease::new();
        let archive = b"archive";
        rel.write(
            "4.0.0-alpha.2",
            "linux-x64",
            &manifest_for("4.0.0-alpha.2", "darwin-arm64", "a.tar.gz", archive),
            None,
        );
        std::fs::write(rel.tmp.path().join("4.0.0-alpha.2/linux-x64/a.tar.gz"), archive).unwrap();
        let err = fetch_verified_bundle(&rel.source(), "4.0.0-alpha.2", "linux-x64", None).await.unwrap_err();
        assert!(matches!(err, ReleaseError::ManifestMismatch(ref m) if m.contains("target")), "{err:?}");
    }

    #[tokio::test]
    async fn local_dir_unsigned_traversal_manifest_fails_at_signature_before_any_archive_read() {
        let rel = LocalRelease::new();
        let manifest = manifest_for("4.0.0-alpha.2", "linux-x64", "../../../etc/passwd", b"x");
        // A well-formed base64 signature from a different key: the manifest is not ours.
        let (other_pkcs8, _) = generate_ed25519_keypair().unwrap();
        let forged = sign_manifest_pkcs8(&serde_json::to_vec_pretty(&manifest).unwrap(), &other_pkcs8).unwrap();
        rel.write("4.0.0-alpha.2", "linux-x64", &manifest, Some(&forged));
        // Had the archive been read first, the missing file would surface as an I/O error.
        let err = fetch_verified_bundle(&rel.source(), "4.0.0-alpha.2", "linux-x64", None).await.unwrap_err();
        assert!(matches!(err, ReleaseError::Signature(_)), "{err:?}");

        rel.write("4.0.0-alpha.2", "linux-x64", &manifest, Some("not base64 !!"));
        let err = fetch_verified_bundle(&rel.source(), "4.0.0-alpha.2", "linux-x64", None).await.unwrap_err();
        assert!(matches!(err, ReleaseError::Signature(_)), "{err:?}");
    }

    #[tokio::test]
    async fn local_dir_rejects_signed_archive_name_that_is_not_a_single_file_name() {
        let rel = LocalRelease::new();
        for bad in ["sub/a.tar.gz", "../a.tar.gz", "..", ".", "./a.tar.gz", "a\\b.tar.gz", "/abs.tar.gz", "", "c:a.zip"]
        {
            rel.write("4.0.0-alpha.2", "linux-x64", &manifest_for("4.0.0-alpha.2", "linux-x64", bad, b"x"), None);
            let err = fetch_verified_bundle(&rel.source(), "4.0.0-alpha.2", "linux-x64", None).await.unwrap_err();
            assert!(matches!(err, ReleaseError::InvalidName(_)), "{bad:?}: {err:?}");
        }
    }

    #[tokio::test]
    async fn fetch_rejects_version_or_target_that_is_not_a_plain_token() {
        let rel = LocalRelease::new();
        for (version, target) in [("../x", "linux-x64"), ("4.0.0", "../linux-x64"), ("..", "linux-x64"), ("", "x")] {
            let err = fetch_verified_bundle(&rel.source(), version, target, None).await.unwrap_err();
            assert!(matches!(err, ReleaseError::InvalidName(_)), "{version:?}/{target:?}: {err:?}");
        }
    }

    #[tokio::test]
    async fn local_dir_rejects_oversized_manifest() {
        let rel = LocalRelease::new();
        let dir = rel.tmp.path().join("4.0.0-alpha.2/linux-x64");
        std::fs::create_dir_all(&dir).unwrap();
        let big = vec![b' '; usize::try_from(MAX_MANIFEST_BYTES).unwrap() + 1];
        std::fs::write(dir.join("manifest.json"), big).unwrap();
        std::fs::write(dir.join("manifest.sig"), "AAAA").unwrap();
        let err = fetch_verified_bundle(&rel.source(), "4.0.0-alpha.2", "linux-x64", None).await.unwrap_err();
        assert!(matches!(err, ReleaseError::TooLarge { .. }), "{err:?}");
    }

    // -----------------------------------------------------------------------------------------
    // tar.gz unpacking
    // -----------------------------------------------------------------------------------------

    /// A header whose name is written raw (bypassing `tar`'s own path checks).
    fn raw_header(name: &str, kind: tar::EntryType, size: u64, mode: u32, link: Option<&str>) -> tar::Header {
        let mut h = tar::Header::new_gnu();
        let bytes = name.as_bytes();
        h.as_gnu_mut().unwrap().name[..bytes.len()].copy_from_slice(bytes);
        h.set_entry_type(kind);
        h.set_size(size);
        h.set_mode(mode);
        if let Some(link) = link {
            h.set_link_name(link).unwrap();
        }
        h.set_cksum();
        h
    }

    enum E<'a> {
        File(&'a str, &'a [u8]),
        Mode(&'a str, &'a [u8], u32),
        Dir(&'a str),
        Other(&'a str, tar::EntryType, Option<&'a str>),
    }

    fn tar_gz(entries: &[E<'_>]) -> Vec<u8> {
        let mut b = tar::Builder::new(Vec::new());
        for e in entries {
            match e {
                E::File(name, data) => {
                    b.append(&raw_header(name, tar::EntryType::Regular, data.len() as u64, 0o644, None), *data)
                        .unwrap();
                }
                E::Mode(name, data, mode) => {
                    b.append(&raw_header(name, tar::EntryType::Regular, data.len() as u64, *mode, None), *data)
                        .unwrap();
                }
                E::Dir(name) => {
                    b.append(&raw_header(name, tar::EntryType::Directory, 0, 0o755, None), io::empty()).unwrap()
                }
                E::Other(name, kind, link) => b.append(&raw_header(name, *kind, 0, 0o644, *link), io::empty()).unwrap(),
            }
        }
        let tar_bytes = b.into_inner().unwrap();
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(&tar_bytes).unwrap();
        gz.finish().unwrap()
    }

    fn unpack_tar(entries: &[E<'_>], root: Option<&str>) -> (tempfile::TempDir, Result<(), ReleaseError>) {
        let tmp = tempfile::tempdir().unwrap();
        let result = unpack_tar_gz_safely(io::Cursor::new(tar_gz(entries)), &tmp.path().join("out"), root);
        (tmp, result)
    }

    fn assert_archive_err(result: Result<(), ReleaseError>, needle: &str) {
        match result {
            Err(ReleaseError::Archive(msg)) => assert!(msg.contains(needle), "{needle:?} not in {msg:?}"),
            other => panic!("expected Archive error containing {needle:?}, got {other:?}"),
        }
    }

    #[test]
    fn tar_unpacks_root_dir_files_and_strips_special_mode_bits() {
        let (tmp, result) = unpack_tar(
            &[E::Dir("./"), E::Dir("./app/"), E::Mode("./app/cf-host", b"bin", 0o4755), E::File("app/readme", b"hi")],
            Some("app"),
        );
        result.unwrap();
        let out = tmp.path().join("out/app");
        assert_eq!(std::fs::read(out.join("cf-host")).unwrap(), b"bin");
        assert_eq!(std::fs::read(out.join("readme")).unwrap(), b"hi");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(out.join("cf-host")).unwrap().permissions().mode();
            assert_eq!(mode & 0o7777, 0o755);
        }
    }

    #[test]
    fn tar_rejects_parent_dir_and_absolute_paths() {
        assert_archive_err(unpack_tar(&[E::File("../evil", b"x")], None).1, "traversal");
        assert_archive_err(unpack_tar(&[E::File("a/../../evil", b"x")], None).1, "traversal");
        assert_archive_err(unpack_tar(&[E::File("/etc/evil", b"x")], None).1, "absolute");
        assert_archive_err(unpack_tar(&[E::File("a\\..\\evil", b"x")], None).1, "backslash");
        assert_archive_err(
            unpack_tar(&[E::File("C:evil", b"x")], None).1,
            if cfg!(windows) { "absolute" } else { "':'" },
        );
    }

    #[test]
    fn tar_rejects_links_and_special_files() {
        let (tmp, result) = unpack_tar(&[E::Other("link", tar::EntryType::Symlink, Some("/etc/passwd"))], None);
        assert_archive_err(result, "Symlink");
        assert!(std::fs::symlink_metadata(tmp.path().join("out/link")).is_err());
        assert_archive_err(
            unpack_tar(&[E::File("a", b"x"), E::Other("b", tar::EntryType::Link, Some("a"))], None).1,
            "Link",
        );
        assert_archive_err(unpack_tar(&[E::Other("fifo", tar::EntryType::Fifo, None)], None).1, "Fifo");
        assert_archive_err(unpack_tar(&[E::Other("chr", tar::EntryType::Char, None)], None).1, "Char");
        assert_archive_err(unpack_tar(&[E::Other("blk", tar::EntryType::Block, None)], None).1, "Block");
    }

    #[test]
    fn tar_rejects_duplicate_paths() {
        assert_archive_err(unpack_tar(&[E::File("a", b"1"), E::File("a", b"2")], None).1, "duplicate");
        assert_archive_err(unpack_tar(&[E::File("a", b"1"), E::File("./a", b"2")], None).1, "duplicate");
        assert_archive_err(unpack_tar(&[E::File("Bin", b"1"), E::File("bin", b"2")], None).1, "duplicate");
    }

    #[test]
    fn tar_rejects_entries_outside_expected_root() {
        assert_archive_err(unpack_tar(&[E::File("other/a", b"x")], Some("app")).1, "expected root");
        assert_archive_err(unpack_tar(&[E::File("a", b"x")], Some("app")).1, "expected root");
    }

    #[test]
    fn tar_rejects_too_many_entries() {
        let tmp = tempfile::tempdir().unwrap();
        let bytes = tar_gz(&[E::File("a", b"1"), E::File("b", b"2"), E::File("c", b"3"), E::File("d", b"4")]);
        let limits = UnpackLimits { max_entries: 3, max_expanded_bytes: 1024 };
        let result = unpack_tar_gz_with_limits(io::Cursor::new(bytes), tmp.path(), None, limits);
        assert_archive_err(result, "more than 3 entries");
    }

    #[test]
    fn tar_counts_bytes_actually_written_against_the_expanded_budget() {
        let limits = UnpackLimits { max_entries: 100, max_expanded_bytes: 1024 };
        // One highly compressible file far over the budget.
        let zeros = vec![0u8; 64 * 1024];
        let tmp = tempfile::tempdir().unwrap();
        let bomb = tar_gz(&[E::File("bomb", &zeros)]);
        assert!(bomb.len() < 1024, "the test archive itself is small: {}", bomb.len());
        let err = unpack_tar_gz_with_limits(io::Cursor::new(bomb), tmp.path(), None, limits).unwrap_err();
        assert!(matches!(err, ReleaseError::TooLarge { limit: 1024, .. }), "{err:?}");
        // The budget is cumulative across files.
        let tmp = tempfile::tempdir().unwrap();
        let two = tar_gz(&[E::File("a", &[1u8; 600]), E::File("b", &[2u8; 600])]);
        let err = unpack_tar_gz_with_limits(io::Cursor::new(two), tmp.path(), None, limits).unwrap_err();
        assert!(matches!(err, ReleaseError::TooLarge { .. }), "{err:?}");
        // Exactly at the budget passes.
        let tmp = tempfile::tempdir().unwrap();
        let exact = tar_gz(&[E::File("a", &[1u8; 1024])]);
        unpack_tar_gz_with_limits(io::Cursor::new(exact), tmp.path(), None, limits).unwrap();
    }

    #[test]
    fn capped_reader_fails_past_its_limit() {
        let mut capped = CappedReader { inner: io::Cursor::new(vec![7u8; 10]), remaining: 4 };
        let mut out = Vec::new();
        assert!(io::Read::read_to_end(&mut capped, &mut out).is_err());
        let mut exact = CappedReader { inner: io::Cursor::new(vec![7u8; 4]), remaining: 4 };
        let mut out = Vec::new();
        io::Read::read_to_end(&mut exact, &mut out).unwrap();
        assert_eq!(out.len(), 4);
    }

    #[cfg(unix)]
    #[test]
    fn tar_refuses_to_write_through_an_existing_directory_link() {
        let tmp = tempfile::tempdir().unwrap();
        let outside = tmp.path().join("outside");
        let dest = tmp.path().join("out");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::create_dir_all(&dest).unwrap();
        std::os::unix::fs::symlink(&outside, dest.join("app")).unwrap();
        let result = unpack_tar_gz_safely(io::Cursor::new(tar_gz(&[E::File("app/x", b"x")])), &dest, None);
        assert_archive_err(result, "escapes the destination");
        assert!(!outside.join("x").exists());
    }

    // -----------------------------------------------------------------------------------------
    // zip unpacking
    // -----------------------------------------------------------------------------------------

    fn zip_bytes(build: impl FnOnce(&mut zip::ZipWriter<io::Cursor<Vec<u8>>>)) -> Vec<u8> {
        let mut zw = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
        build(&mut zw);
        zw.finish().unwrap().into_inner()
    }

    fn zip_opts() -> zip::write::SimpleFileOptions {
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated)
    }

    /// Replaces every occurrence of `from` with the same-length `to` (local and central headers).
    fn patch(mut bytes: Vec<u8>, from: &[u8], to: &[u8]) -> Vec<u8> {
        assert_eq!(from.len(), to.len());
        let mut i = 0;
        let mut hits = 0;
        while i + from.len() <= bytes.len() {
            if &bytes[i..i + from.len()] == from {
                bytes[i..i + from.len()].copy_from_slice(to);
                hits += 1;
            }
            i += 1;
        }
        assert!(hits >= 2, "expected the name in local and central headers");
        bytes
    }

    fn unpack_zip(bytes: Vec<u8>) -> Result<(), ReleaseError> {
        let tmp = tempfile::tempdir().unwrap();
        unpack_zip_safely(io::Cursor::new(bytes), tmp.path(), None)
    }

    #[test]
    fn zip_unpacks_plain_files_and_directories() {
        let bytes = zip_bytes(|zw| {
            zw.add_directory("bin/", zip_opts()).unwrap();
            zw.start_file("bin/cf-host.exe", zip_opts().unix_permissions(0o755)).unwrap();
            zw.write_all(b"exe").unwrap();
        });
        let tmp = tempfile::tempdir().unwrap();
        unpack_zip_safely(io::Cursor::new(bytes), tmp.path(), Some("bin")).unwrap();
        assert_eq!(std::fs::read(tmp.path().join("bin/cf-host.exe")).unwrap(), b"exe");
    }

    #[test]
    fn zip_rejects_symlink_entries() {
        let bytes = zip_bytes(|zw| zw.add_symlink("link", "/etc/passwd", zip_opts()).unwrap());
        assert_archive_err(unpack_zip(bytes), "symlink");
    }

    #[test]
    fn zip_rejects_duplicate_paths() {
        let bytes = zip_bytes(|zw| {
            zw.start_file("dupA", zip_opts()).unwrap();
            zw.write_all(b"1").unwrap();
            zw.start_file("dupB", zip_opts()).unwrap();
            zw.write_all(b"2").unwrap();
        });
        assert_archive_err(unpack_zip(patch(bytes, b"dupB", b"dupA")), "duplicate");
        let bytes = zip_bytes(|zw| {
            zw.start_file("dupA", zip_opts()).unwrap();
            zw.write_all(b"1").unwrap();
            zw.start_file("DUPA", zip_opts()).unwrap();
            zw.write_all(b"2").unwrap();
        });
        assert_archive_err(unpack_zip(bytes), "duplicate");
    }

    #[test]
    fn zip_rejects_path_traversal() {
        let bytes = zip_bytes(|zw| {
            zw.start_file("zz/evil", zip_opts()).unwrap();
            zw.write_all(b"x").unwrap();
        });
        assert_archive_err(unpack_zip(patch(bytes, b"zz/evil", b"../evil")), "traversal");
        let bytes = zip_bytes(|zw| {
            zw.start_file("zzetc/x", zip_opts()).unwrap();
            zw.write_all(b"x").unwrap();
        });
        assert!(matches!(unpack_zip(patch(bytes, b"zzetc/x", b"/etc/xx")), Err(ReleaseError::Archive(_))));
    }

    #[test]
    fn zip_counts_bytes_actually_written_against_the_expanded_budget() {
        let bytes = zip_bytes(|zw| {
            zw.start_file("bomb", zip_opts()).unwrap();
            zw.write_all(&vec![0u8; 64 * 1024]).unwrap();
        });
        let tmp = tempfile::tempdir().unwrap();
        let limits = UnpackLimits { max_entries: 10, max_expanded_bytes: 1024 };
        let err = unpack_zip_with_limits(io::Cursor::new(bytes), tmp.path(), None, limits).unwrap_err();
        assert!(matches!(err, ReleaseError::TooLarge { .. }), "{err:?}");
    }

    // -----------------------------------------------------------------------------------------
    // HTTPS helpers
    // -----------------------------------------------------------------------------------------

    #[tokio::test]
    async fn http_helpers_refuse_plain_http() {
        let client = build_https_client(FEED_TIMEOUT).unwrap();
        let err =
            http_get_bytes_limited(&client, "http://127.0.0.1:9/manifest.json", MAX_MANIFEST_BYTES).await.unwrap_err();
        assert!(matches!(err, ReleaseError::InsecureUrl(_)), "{err:?}");
        let err = http_get_bytes_limited(&client, "not a url", MAX_MANIFEST_BYTES).await.unwrap_err();
        assert!(matches!(err, ReleaseError::InsecureUrl(_)), "{err:?}");

        // The client itself refuses plain HTTP, before any connection is attempted.
        let sent = client.get("http://127.0.0.1:9/").send().await;
        assert!(sent.is_err(), "https_only client sent a plain-HTTP request");

        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("archive.tar.gz");
        let err = http_download_verified_to_file(&client, "http://127.0.0.1:9/a", &dest, 1, "00", 10, |_, _| {})
            .await
            .unwrap_err();
        assert!(matches!(err, ReleaseError::InsecureUrl(_)), "{err:?}");
        assert!(!dest.exists() && !tmp.path().join("archive.tar.gz.part").exists());

        let err = fetch_verified_bundle(
            &ReleaseSource::HttpsBaseUrl("http://127.0.0.1:9".into()),
            "4.0.0",
            "linux-x64",
            Some(&[0u8; 32]),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, ReleaseError::InsecureUrl(_)), "{err:?}");
    }

    #[test]
    fn append_limited_refuses_before_buffering_past_the_limit() {
        let mut body = Vec::new();
        append_limited(&mut body, b"12345", 8, "u").unwrap();
        let err = append_limited(&mut body, b"6789", 8, "u").unwrap_err();
        assert!(matches!(err, ReleaseError::TooLarge { limit: 8, .. }), "{err:?}");
        assert_eq!(body, b"12345");
        append_limited(&mut body, b"678", 8, "u").unwrap();
    }

    #[test]
    fn download_sink_renames_over_existing_dest_and_throttles_progress() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("app.tar.gz");
        std::fs::write(&dest, b"old").unwrap();
        let data = vec![5u8; 50];
        let mut calls = Vec::new();
        let mut sink = DownloadSink::create("u", &dest, 50, 100, |got, total| calls.push((got, total))).unwrap();
        for byte in &data {
            sink.push(std::slice::from_ref(byte)).unwrap();
        }
        sink.finish(&sha256_hex(&data).to_ascii_uppercase()).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), data);
        assert!(!tmp.path().join("app.tar.gz.part").exists());
        assert_eq!(calls.first(), Some(&(1, Some(50))));
        assert_eq!(calls.last(), Some(&(50, Some(50))));
        assert!(calls.len() < 10, "progress not throttled: {} calls", calls.len());
    }

    #[test]
    fn download_sink_removes_part_on_size_or_digest_mismatch() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("app.tar.gz");
        let part = tmp.path().join("app.tar.gz.part");
        std::fs::write(&dest, b"old").unwrap();

        // More bytes than announced.
        let mut sink = DownloadSink::create("u", &dest, 3, 100, |_, _| {}).unwrap();
        assert!(part.exists());
        let err = sink.push(b"1234").unwrap_err();
        assert!(matches!(err, ReleaseError::SizeMismatch { expected: 3, actual: 4, .. }), "{err:?}");
        drop(sink);
        assert!(!part.exists());

        // Fewer bytes than announced.
        let mut sink = DownloadSink::create("u", &dest, 3, 100, |_, _| {}).unwrap();
        sink.push(b"12").unwrap();
        let err = sink.finish(&sha256_hex(b"12")).unwrap_err();
        assert!(matches!(err, ReleaseError::SizeMismatch { expected: 3, actual: 2, .. }), "{err:?}");
        assert!(!part.exists());

        // Right size, wrong digest.
        let mut sink = DownloadSink::create("u", &dest, 3, 100, |_, _| {}).unwrap();
        sink.push(b"123").unwrap();
        let err = sink.finish(&sha256_hex(b"124")).unwrap_err();
        assert!(matches!(err, ReleaseError::DigestMismatch { .. }), "{err:?}");
        assert!(!part.exists());

        // Larger than the limit: refused before a file is made.
        let err = DownloadSink::create("u", &dest, 101, 100, |_, _| {}).err().unwrap();
        assert!(matches!(err, ReleaseError::TooLarge { .. }), "{err:?}");
        assert!(!part.exists());

        assert_eq!(std::fs::read(&dest).unwrap(), b"old");
    }
    // -----------------------------------------------------------------------------------------
    // Conditional GET and the loopback HTTPS fixture
    // -----------------------------------------------------------------------------------------

    /// A self-signed `localhost` / `127.0.0.1` certificate (P-256, `CA:FALSE`, serverAuth, valid to
    /// 2126) and its key, made only for these tests: a loopback server the client trusts through
    /// [`build_https_client_with_extra_root_pem`], with certificate checks left on.
    const FIXTURE_CERT_DER_B64: &str = "MIIBnTCCAUKgAwIBAgIUXlc828bP/C0NJly4CI6Za7y3T7UwCgYIKoZIzj0EAwIwFDESMBAGA1UEAwwJbG9jYWxob3N0MCAXDTI2MTIwNzExMjc0NFoYDzIxMjYxMTEzMTEyNzQ0WjAUMRIwEAYDVQQDDAlsb2NhbGhvc3QwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAATL6uEqrPmyyp0jGP5r9A/LvnGccS3P0mVkbcOhd4XFgnUvefi/gi9NKiR60UcoLjJ974lvrZwiL7SQVWYF3KBvo3AwbjAdBgNVHQ4EFgQUI891PO00AXGWe/pOC/CUSXo2UcUwGgYDVR0RBBMwEYIJbG9jYWxob3N0hwR/AAABMAwGA1UdEwEB/wQCMAAwDgYDVR0PAQH/BAQDAgeAMBMGA1UdJQQMMAoGCCsGAQUFBwMBMAoGCCqGSM49BAMCA0kAMEYCIQC6HWLmLdkKY1D/HVMHtM696Txg3GdPuepFhEq9vWegfgIhAPAaQiAMMmgYTyVqJpNiqPgZwqYG/MgdAGiOrKW6luOu";
    const FIXTURE_KEY_PKCS8_B64: &str = "MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgzZxjLlI1bnKvc4pe8poLKVbbidR1OgOBQrLPqfs/dCehRANCAATL6uEqrPmyyp0jGP5r9A/LvnGccS3P0mVkbcOhd4XFgnUvefi/gi9NKiR60UcoLjJ974lvrZwiL7SQVWYF3KBv";

    #[allow(deprecated, reason = "ring is the one TLS crypto provider (no aws-lc-rs)")]
    fn ring_provider() -> rustls::crypto::CryptoProvider {
        rustls::crypto::ring::default_provider()
    }

    fn fixture_cert_pem() -> Vec<u8> {
        let mut pem = String::from("-----BEGIN CERTIFICATE-----\n");
        for line in FIXTURE_CERT_DER_B64.as_bytes().chunks(64) {
            pem.push_str(std::str::from_utf8(line).unwrap());
            pem.push('\n');
        }
        pem.push_str("-----END CERTIFICATE-----\n");
        pem.into_bytes()
    }

    /// One canned response: status line, extra headers, body.
    struct Canned {
        status: &'static str,
        headers: Vec<(&'static str, String)>,
        body: Vec<u8>,
    }

    impl Canned {
        fn new(status: &'static str, body: &[u8]) -> Self {
            Self { status, headers: Vec::new(), body: body.to_vec() }
        }

        fn header(mut self, name: &'static str, value: &str) -> Self {
            self.headers.push((name, value.to_owned()));
            self
        }
    }

    /// A blocking HTTPS/1.1 server on `127.0.0.1` answering one connection per canned response,
    /// in order, and recording each request's head (lowercased).
    struct LoopbackHttps {
        port: u16,
        requests: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    }

    impl LoopbackHttps {
        fn start(responses: Vec<Canned>) -> Self {
            use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
            let cert = CertificateDer::from(STANDARD.decode(FIXTURE_CERT_DER_B64).unwrap());
            let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(STANDARD.decode(FIXTURE_KEY_PKCS8_B64).unwrap()));
            let config = rustls::ServerConfig::builder_with_provider(std::sync::Arc::new(ring_provider()))
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(vec![cert], key)
                .unwrap();
            let config = std::sync::Arc::new(config);
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let seen = requests.clone();
            std::thread::spawn(move || {
                let mut responses = responses.into_iter();
                let mut next = responses.next();
                while let Some(canned) = next.take() {
                    let Ok((tcp, _)) = listener.accept() else { return };
                    let conn = rustls::ServerConnection::new(config.clone()).unwrap();
                    let mut tls = rustls::StreamOwned::new(conn, tcp);
                    match read_request_head(&mut tls) {
                        Some(head) => {
                            seen.lock().unwrap().push(head.to_ascii_lowercase());
                            let mut out = format!(
                                "HTTP/1.1 {}\r\nContent-Length: {}\r\nConnection: close\r\n",
                                canned.status,
                                canned.body.len()
                            );
                            for (name, value) in &canned.headers {
                                out.push_str(&format!("{name}: {value}\r\n"));
                            }
                            out.push_str("\r\n");
                            let _ = tls.write_all(out.as_bytes());
                            let _ = tls.write_all(&canned.body);
                            tls.conn.send_close_notify();
                            let _ = tls.flush();
                            next = responses.next();
                        }
                        // A refused handshake uses up no canned response.
                        None => next = Some(canned),
                    }
                }
            });
            Self { port, requests }
        }

        fn url(&self, path: &str) -> String {
            format!("https://localhost:{}{path}", self.port)
        }

        fn requests(&self) -> Vec<String> {
            self.requests.lock().unwrap().clone()
        }
    }

    fn read_request_head(tls: &mut impl io::Read) -> Option<String> {
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            if head.len() > 16 * 1024 || tls.read(&mut byte).ok()? == 0 {
                return None;
            }
            head.push(byte[0]);
        }
        String::from_utf8(head).ok()
    }

    fn fixture_client() -> reqwest::Client {
        build_https_client_with_extra_root_pem(FEED_TIMEOUT, &fixture_cert_pem()).unwrap()
    }

    #[tokio::test]
    async fn conditional_get_reads_etag_then_sends_it_and_tells_304_from_429() {
        let server = LoopbackHttps::start(vec![
            Canned::new("200 OK", b"feed-v1").header("ETag", "\"abc123\""),
            Canned::new("304 Not Modified", b""),
            Canned::new("429 Too Many Requests", b"slow down").header("Retry-After", "120"),
            Canned::new("429 Too Many Requests", b""),
            Canned::new("500 Internal Server Error", b"oops"),
            Canned::new("200 OK", &[7u8; 64]),
        ]);
        let client = fixture_client();
        let url = server.url("/alpha.json");

        let first = http_get_bytes_conditional(&client, &url, None, 1024).await.unwrap();
        assert_eq!(first, ConditionalGetOutcome::Ok { bytes: b"feed-v1".to_vec(), etag: Some("\"abc123\"".into()) });
        let second = http_get_bytes_conditional(&client, &url, Some("\"abc123\""), 1024).await.unwrap();
        assert_eq!(second, ConditionalGetOutcome::NotModified);
        let third = http_get_bytes_conditional(&client, &url, None, 1024).await.unwrap();
        assert_eq!(third, ConditionalGetOutcome::RateLimited { retry_after_secs: Some(120) });
        let fourth = http_get_bytes_conditional(&client, &url, None, 1024).await.unwrap();
        assert_eq!(fourth, ConditionalGetOutcome::RateLimited { retry_after_secs: None });
        let err = http_get_bytes_conditional(&client, &url, None, 1024).await.unwrap_err();
        assert!(matches!(&err, ReleaseError::Download { detail, .. } if detail.contains("500")), "{err:?}");
        let err = http_get_bytes_conditional(&client, &url, None, 63).await.unwrap_err();
        assert!(matches!(err, ReleaseError::TooLarge { limit: 63, .. }), "{err:?}");

        let requests = server.requests();
        assert_eq!(requests.len(), 6);
        assert!(!requests[0].contains("if-none-match"), "{}", requests[0]);
        assert!(requests[1].contains("if-none-match: \"abc123\"\r\n"), "{}", requests[1]);
        assert!(requests[0].starts_with("get /alpha.json http/1.1\r\n"), "{}", requests[0]);
    }

    #[tokio::test]
    async fn the_fixture_is_refused_without_its_extra_root_and_bad_pem_is_refused() {
        let server = LoopbackHttps::start(vec![Canned::new("200 OK", b"ok")]);
        let plain = build_https_client(FEED_TIMEOUT).unwrap();
        let err = http_get_bytes_conditional(&plain, &server.url("/x"), None, 1024).await.unwrap_err();
        assert!(matches!(err, ReleaseError::Download { .. }), "certificate checks are off: {err:?}");
        // The same server is trusted once its root is added.
        let got = http_get_bytes_conditional(&fixture_client(), &server.url("/x"), None, 1024).await.unwrap();
        assert_eq!(got, ConditionalGetOutcome::Ok { bytes: b"ok".to_vec(), etag: None });

        for bad in [&b""[..], b"not a certificate", b"-----BEGIN CERTIFICATE-----\n!!!\n-----END CERTIFICATE-----\n"] {
            assert!(build_https_client_with_extra_root_pem(FEED_TIMEOUT, bad).is_err(), "{bad:?}");
        }
        let err = http_get_bytes_conditional(&plain, "http://127.0.0.1:9/feed", Some("\"x\""), 10).await.unwrap_err();
        assert!(matches!(err, ReleaseError::InsecureUrl(_)), "{err:?}");
    }

    #[test]
    fn etags_and_retry_after_are_bounded() {
        assert_eq!(usable_etag(" W/\"v1\" "), Some("W/\"v1\""));
        assert_eq!(usable_etag(""), None);
        assert_eq!(usable_etag("bad\u{7f}tag"), None);
        assert_eq!(usable_etag("caf\u{e9}"), None);
        assert_eq!(usable_etag(&"e".repeat(MAX_ETAG_BYTES)).map(str::len), Some(MAX_ETAG_BYTES));
        assert_eq!(usable_etag(&"e".repeat(MAX_ETAG_BYTES + 1)), None);

        assert_eq!(parse_retry_after_secs("120"), Some(120));
        assert_eq!(parse_retry_after_secs(" 0 "), Some(0));
        assert_eq!(parse_retry_after_secs("99999999999"), Some(MAX_RETRY_AFTER_SECS));
        assert_eq!(parse_retry_after_secs("18446744073709551616"), Some(MAX_RETRY_AFTER_SECS));
        assert_eq!(parse_retry_after_secs("Wed, 21 Oct 2015 07:28:00 GMT"), None);
        assert_eq!(parse_retry_after_secs("-5"), None);
        assert_eq!(parse_retry_after_secs(""), None);
    }

    /// Set in the child process [`ring_tls_works_in_a_fresh_process`] starts.
    const TLS_CHILD_SENTINEL: &str = "CF4_TLS_CHILD_CHECK";

    /// Runs itself again as a brand-new test process, where no `rustls` crypto provider has been
    /// installed by anything: building the release HTTPS client there must install `ring` and
    /// complete a real TLS handshake, never panic with "no process-level CryptoProvider".
    #[test]
    fn ring_tls_works_in_a_fresh_process() {
        if cf_base::env::Env::from_process().os(TLS_CHILD_SENTINEL).is_some() {
            assert!(rustls::crypto::CryptoProvider::get_default().is_none(), "a provider was installed already");
            build_https_client(FEED_TIMEOUT).unwrap();
            let installed = rustls::crypto::CryptoProvider::get_default().expect("no provider after building");
            let suites =
                |p: &rustls::crypto::CryptoProvider| p.cipher_suites.iter().map(|s| s.suite()).collect::<Vec<_>>();
            assert_eq!(suites(installed), suites(&ring_provider()));
            let server = LoopbackHttps::start(vec![Canned::new("200 OK", b"child")]);
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let got =
                runtime.block_on(http_get_bytes_conditional(&fixture_client(), &server.url("/c"), None, 64)).unwrap();
            assert_eq!(got, ConditionalGetOutcome::Ok { bytes: b"child".to_vec(), etag: None });
            return;
        }
        let name = "release::tests::ring_tls_works_in_a_fresh_process";
        let out = cf_process::Program::new(std::env::current_exe().unwrap())
            .args(["--exact", name, "--test-threads=1", "--nocapture"])
            .env(TLS_CHILD_SENTINEL, "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.success(), "child failed ({:?}):\n{stdout}\n{stderr}", out.code);
        assert!(stdout.contains("1 passed"), "the child ran no test:\n{stdout}\n{stderr}");
        assert!(!stderr.contains("CryptoProvider"), "{stderr}");
    }
}
