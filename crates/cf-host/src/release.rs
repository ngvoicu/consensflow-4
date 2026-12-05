//! Signed host-only release archives, Ed25519 manifest signing/verification, and bundle fetching (`RM-09`).
//!
//! Enforces strict local Ed25519 signature verification (`ring`) and SHA-256 digest validation
//! before any archive is unpacked or uploaded to a remote machine. HTTP downloads use `reqwest`
//! strictly with the single `ring` `rustls` crypto provider (zero `aws-lc-rs`).

use std::io::{self, Read as _};
use std::path::{Path, PathBuf};
use std::sync::Once;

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

/// Computes lowercase hex SHA-256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Computes lowercase hex SHA-256 of a file on disk.
pub fn sha256_file(path: &Path) -> io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 32 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    Ok(out)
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
    let actual = sha256_hex(archive_bytes);
    let expected = manifest.archive_sha256.trim().to_ascii_lowercase();
    if actual != expected {
        return Err(ReleaseError::DigestMismatch { what: manifest.archive_name.clone(), expected, actual });
    }
    Ok(manifest)
}

/// Fetches and cryptographically verifies a host-only release bundle from `source`.
pub async fn fetch_verified_bundle(
    source: &ReleaseSource,
    version: &str,
    target: &str,
    public_key_raw: Option<&[u8]>,
) -> Result<VerifiedBundle, ReleaseError> {
    match source {
        ReleaseSource::LocalDir(root) => {
            let dir = root.join(version).join(target);
            let manifest_bytes = std::fs::read(dir.join("manifest.json"))?;
            let sig_b64 = std::fs::read_to_string(dir.join("manifest.sig"))?;
            let key_bytes: Vec<u8> = match public_key_raw {
                Some(k) => k.to_vec(),
                None => {
                    // Local dev / Candidate release directories carry their matching `public.key`
                    // (raw 32 bytes or base64-encoded 32 bytes).
                    let raw =
                        std::fs::read(root.join("public.key")).or_else(|_| std::fs::read(dir.join("public.key")))?;
                    decode_public_key_bytes(&raw)?
                }
            };
            let parsed_prelim: ReleaseManifest = serde_json::from_slice(&manifest_bytes)?;
            let archive_bytes = std::fs::read(dir.join(&parsed_prelim.archive_name))?;
            let manifest = verify_archive_bundle(&manifest_bytes, &sig_b64, &archive_bytes, &key_bytes)?;
            Ok(VerifiedBundle { manifest, manifest_bytes, signature_b64: sig_b64.trim().to_owned(), archive_bytes })
        }
        ReleaseSource::HttpsBaseUrl(base) => {
            let Some(key_bytes) = public_key_raw else {
                return Err(ReleaseError::Signature(
                    "a pinned Ed25519 release public key is required for HTTPS downloads".to_owned(),
                ));
            };
            ensure_ring_tls_provider();
            let client = reqwest::Client::builder()
                .user_agent(format!("consensflow4/{}", env!("CARGO_PKG_VERSION")))
                .build()
                .map_err(|e| ReleaseError::Download { url: base.clone(), detail: e.to_string() })?;
            let prefix = format!("{}/v{version}", base.trim_end_matches('/'));
            let manifest_url = format!("{prefix}/consensflow4-host-{target}-manifest.json");
            let sig_url = format!("{prefix}/consensflow4-host-{target}-manifest.sig");
            let manifest_bytes = http_get_bytes(&client, &manifest_url).await?;
            let sig_bytes = http_get_bytes(&client, &sig_url).await?;
            let sig_b64 = String::from_utf8(sig_bytes)
                .map_err(|e| ReleaseError::Signature(format!("non-UTF-8 manifest.sig: {e}")))?;
            verify_manifest_signature(&manifest_bytes, &sig_b64, key_bytes)?;
            let parsed: ReleaseManifest = serde_json::from_slice(&manifest_bytes)?;
            let archive_url = format!("{prefix}/{}", parsed.archive_name);
            let archive_bytes = http_get_bytes(&client, &archive_url).await?;
            let manifest = verify_archive_bundle(&manifest_bytes, &sig_b64, &archive_bytes, key_bytes)?;
            Ok(VerifiedBundle { manifest, manifest_bytes, signature_b64: sig_b64.trim().to_owned(), archive_bytes })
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

async fn http_get_bytes(client: &reqwest::Client, url: &str) -> Result<Vec<u8>, ReleaseError> {
    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| ReleaseError::Download { url: url.to_owned(), detail: e.to_string() })?;
    if !resp.status().is_success() {
        return Err(ReleaseError::Download { url: url.to_owned(), detail: format!("HTTP {}", resp.status()) });
    }
    resp.bytes()
        .await
        .map(|b| b.to_vec())
        .map_err(|e| ReleaseError::Download { url: url.to_owned(), detail: e.to_string() })
}

/// Unpacks a verified `.tar.gz` or `.zip` host archive safely into `dest_dir`, refusing path
/// traversal (`..` or absolute entries) and validating each file against `manifest.files`.
pub fn unpack_verified_archive(bundle: &VerifiedBundle, dest_dir: &Path) -> Result<(), ReleaseError> {
    std::fs::create_dir_all(dest_dir)?;
    if bundle.manifest.archive_name.ends_with(".tar.gz") {
        let gz = flate2::read::GzDecoder::new(io::Cursor::new(&bundle.archive_bytes));
        let mut archive = tar::Archive::new(gz);
        for entry in archive.entries()? {
            let mut entry = entry?;
            let rel = entry.path()?.into_owned();
            validate_safe_rel_path(&rel)?;
            let out_path = dest_dir.join(&rel);
            if let Some(parent) = out_path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            entry.unpack(&out_path)?;
        }
    } else if bundle.manifest.archive_name.ends_with(".zip") {
        let mut archive = zip::ZipArchive::new(io::Cursor::new(&bundle.archive_bytes))
            .map_err(|e| ReleaseError::Archive(e.to_string()))?;
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i).map_err(|e| ReleaseError::Archive(e.to_string()))?;
            let Some(rel) = entry.enclosed_name() else {
                return Err(ReleaseError::Archive(format!("unsafe zip path: {}", entry.name())));
            };
            validate_safe_rel_path(&rel)?;
            let out_path = dest_dir.join(&rel);
            if entry.is_dir() {
                std::fs::create_dir_all(&out_path)?;
            } else {
                if let Some(parent) = out_path.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                let mut out_file = std::fs::File::create(&out_path)?;
                io::copy(&mut entry, &mut out_file)?;
            }
        }
    } else {
        return Err(ReleaseError::Archive(format!("unsupported archive format: {}", bundle.manifest.archive_name)));
    }

    // Verify every unpacked file digest listed in manifest.files.
    for file in &bundle.manifest.files {
        validate_safe_rel_path(Path::new(&file.name))?;
        let path = dest_dir.join(&file.name);
        let actual = sha256_file(&path)?;
        let expected = file.sha256.trim().to_ascii_lowercase();
        if actual != expected {
            return Err(ReleaseError::DigestMismatch { what: file.name.clone(), expected, actual });
        }
    }
    std::fs::write(dest_dir.join("manifest.json"), &bundle.manifest_bytes)?;
    std::fs::write(dest_dir.join("manifest.sig"), format!("{}\n", bundle.signature_b64))?;
    Ok(())
}

fn validate_safe_rel_path(rel: &Path) -> Result<(), ReleaseError> {
    use std::path::Component;
    if rel.is_absolute() {
        return Err(ReleaseError::Archive(format!("absolute archive entry refused: {}", rel.display())));
    }
    for comp in rel.components() {
        if matches!(comp, Component::ParentDir | Component::RootDir | Component::Prefix(_)) {
            return Err(ReleaseError::Archive(format!("path traversal entry refused: {}", rel.display())));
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
}
