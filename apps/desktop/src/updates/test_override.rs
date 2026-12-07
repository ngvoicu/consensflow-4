//! A loopback HTTPS fixture for the update tests (`UPD-12`), in `test-door` builds only: the
//! module itself is compiled only with the `test-door` feature, so no other build reads these
//! variables or has a path that could.
//!
//! - `CF4_TEST_UPDATER_URL`: the fixture's HTTPS base. Feeds are read from `{base}/{channel}.json`
//!   and files from `{base}/releases/download/...`. Only `https://` to `127.0.0.1`, `localhost` or
//!   `[::1]` is taken, with no user, query or fragment.
//! - `CF4_TEST_UPDATER_CERT`: a PEM root certificate file trusted beside the system's (≤ 64 KiB).
//! - `CF4_TEST_UPDATER_KEY`: a throwaway Ed25519 public key (base64, or a file holding it) that
//!   replaces the built-in `k1`.
//! - `CF4_TEST_UPDATER_OS`: the OS version the window believes it runs, to test the OS floor.
//!
//! - `CF4_TEST_UPDATER_DIRECT_RELAUNCH=1`: after a Mac install, start the new app's program
//!   directly instead of through LaunchServices (`UPD-14`), so a smoke test never meets the
//!   person's own installed app.
//!
//! The certificate, key and OS are read only while a valid `CF4_TEST_UPDATER_URL` is set.

use std::io::Read as _;
use std::path::Path;

use cf_base::env::Env;
use cf_host::release::{decode_public_key_bytes, TrustedKey, DEFAULT_KEY_ID};
use tauri::Url;

use super::install_kind::TEST_UPDATER_URL_VAR;
use super::manager::UpdaterConfig;

pub const TEST_UPDATER_CERT_VAR: &str = "CF4_TEST_UPDATER_CERT";
pub const TEST_UPDATER_KEY_VAR: &str = "CF4_TEST_UPDATER_KEY";
pub const TEST_UPDATER_OS_VAR: &str = "CF4_TEST_UPDATER_OS";
pub const TEST_UPDATER_DIRECT_RELAUNCH_VAR: &str = "CF4_TEST_UPDATER_DIRECT_RELAUNCH";

/// Whether a test asked for the new app's program to be started directly after a Mac install.
#[cfg_attr(not(target_os = "macos"), allow(dead_code, reason = "the relaunch is macOS's only"))]
pub fn direct_relaunch_requested(env: &Env) -> bool {
    env.text(TEST_UPDATER_DIRECT_RELAUNCH_VAR) == Some("1")
}

/// The longest root certificate file read.
const MAX_CERT_BYTES: u64 = 64 * 1024;
/// The longest public key file read.
const MAX_KEY_FILE_BYTES: u64 = 4 * 1024;
/// The longest base URL taken.
const MAX_URL_CHARS: usize = 512;

/// What a test asked of the updater.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixtureOverride {
    /// `https://<loopback>[:port][/path]`, without a trailing `/`.
    pub base_url: String,
    pub extra_root_pem: Option<Vec<u8>>,
    /// The base64 text of the throwaway public key, checked to be 32 bytes.
    pub public_key_b64: Option<String>,
    pub os_version: Option<String>,
}

impl FixtureOverride {
    /// The fixture asked for by `env`: `Ok(None)` when `CF4_TEST_UPDATER_URL` is unset, an error
    /// when anything set is refused (the window then has no updater rather than a real one).
    pub fn from_env(env: &Env) -> Result<Option<Self>, String> {
        let Some(raw_url) = env.text(TEST_UPDATER_URL_VAR) else {
            return Ok(None);
        };
        let base_url = validate_loopback_base_url(raw_url)?;
        let extra_root_pem = match env.path(TEST_UPDATER_CERT_VAR) {
            Some(path) => Some(read_capped(&path, MAX_CERT_BYTES, TEST_UPDATER_CERT_VAR)?),
            None => None,
        };
        let public_key_b64 = match env.text(TEST_UPDATER_KEY_VAR) {
            Some(raw) => Some(public_key_text(raw)?),
            None => None,
        };
        let os_version = env.text(TEST_UPDATER_OS_VAR).map(str::to_owned);
        Ok(Some(Self { base_url, extra_root_pem, public_key_b64, os_version }))
    }

    /// Points `config` at the fixture.
    pub fn apply(&self, config: &mut UpdaterConfig) {
        config.feed_base_url = self.base_url.clone();
        config.release_download_prefix = format!("{}/releases/download", self.base_url);
        config.extra_root_pem = self.extra_root_pem.clone();
        if let Some(key) = &self.public_key_b64 {
            // `TrustedKey` holds `'static` text; one key per window, leaked once at startup.
            let leaked: &'static str = Box::leak(key.clone().into_boxed_str());
            config.trusted_keys = vec![TrustedKey { id: DEFAULT_KEY_ID, public_key_b64: leaked }];
        }
        if let Some(os) = &self.os_version {
            config.current_os = Some(os.clone());
        }
    }
}

/// `config`, pointed at the fixture `env` asks for, if any.
pub fn with_fixture(env: &Env, mut config: UpdaterConfig) -> Result<UpdaterConfig, String> {
    if let Some(fixture) = FixtureOverride::from_env(env)? {
        fixture.apply(&mut config);
    }
    Ok(config)
}

/// `raw` as a loopback HTTPS base URL, or why not.
pub fn validate_loopback_base_url(raw: &str) -> Result<String, String> {
    let refuse = |why: &str| Err(format!("{TEST_UPDATER_URL_VAR} is refused: {why}"));
    if raw.chars().count() > MAX_URL_CHARS {
        return refuse("too long");
    }
    // Checked on the text: the parser drops tabs and line breaks and an empty `?` or `#`.
    if raw.chars().any(|c| c.is_control() || c.is_whitespace() || matches!(c, '@' | '?' | '#' | '\\')) {
        return refuse("it may hold no space, control character, '@', '?', '#' or '\\'");
    }
    let Ok(url) = Url::parse(raw) else {
        return refuse("not a URL");
    };
    if url.scheme() != "https" {
        return refuse("only https:// is taken");
    }
    if !url.username().is_empty() || url.password().is_some() || url.query().is_some() || url.fragment().is_some() {
        return refuse("no user, query or fragment is taken");
    }
    // The parser has already put the host in canonical form (`127.1` is `127.0.0.1`).
    if !matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]")) {
        return refuse("the host must be 127.0.0.1, localhost or [::1]");
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

/// The throwaway key: base64 text of 32 bytes, given as such or in a file.
fn public_key_text(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.len() != 32 && decode_public_key_bytes(trimmed.as_bytes()).is_ok() {
        return Ok(trimmed.to_owned());
    }
    let bytes = read_capped(Path::new(trimmed), MAX_KEY_FILE_BYTES, TEST_UPDATER_KEY_VAR)?;
    let text = String::from_utf8(bytes)
        .map_err(|_| format!("{TEST_UPDATER_KEY_VAR}: the key file is not base64 text"))?
        .trim()
        .to_owned();
    if text.len() == 32 {
        return Err(format!("{TEST_UPDATER_KEY_VAR}: the key file must hold base64 text"));
    }
    decode_public_key_bytes(text.as_bytes()).map_err(|e| format!("{TEST_UPDATER_KEY_VAR}: {e}"))?;
    Ok(text)
}

/// At most `cap` bytes of `path`; a longer file is refused.
fn read_capped(path: &Path, cap: u64, var: &str) -> Result<Vec<u8>, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("{var}: cannot open {}: {e}", path.display()))?;
    let mut bytes = Vec::new();
    file.take(cap + 1).read_to_end(&mut bytes).map_err(|e| format!("{var}: cannot read {}: {e}", path.display()))?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > cap {
        return Err(format!("{var}: {} is larger than {cap} bytes", path.display()));
    }
    Ok(bytes)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::updates::install_kind::InstallKind;

    /// A valid Ed25519 public key's base64 (32 bytes of 0x11).
    const KEY_B64: &str = "ERERERERERERERERERERERERERERERERERERERERERE=";

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cf4-test-override-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn loopback_https_bases_are_taken() {
        for (raw, want) in [
            ("https://127.0.0.1:8443", "https://127.0.0.1:8443"),
            ("https://localhost:8443", "https://localhost:8443"),
            ("https://[::1]:8443", "https://[::1]:8443"),
            ("https://127.0.0.1:8443/", "https://127.0.0.1:8443"),
            ("https://LOCALHOST:8443/feeds/", "https://localhost:8443/feeds"),
        ] {
            assert_eq!(validate_loopback_base_url(raw).unwrap(), want, "{raw}");
        }
    }

    #[test]
    fn anything_else_is_refused() {
        for raw in [
            "http://127.0.0.1:8443",
            "http://localhost:8443",
            "https://evil.example.com",
            "https://127.0.0.1.evil.com",
            "https://localhost.evil.com",
            "https://10.0.0.1:8443",
            "https://127.0.0.2:8443",
            "https://0.0.0.0:8443",
            "https://[::2]:8443",
            "https://user@127.0.0.1:8443",
            "https://user:pw@127.0.0.1:8443",
            "https://evil.example.com@127.0.0.1:8443",
            "https://127.0.0.1:8443/?x=1",
            "https://127.0.0.1:8443/?",
            "https://127.0.0.1:8443/#frag",
            "https://127.0.0.1:8443/#",
            "https://127.0.0.1:8443/a\tb",
            "https://127.0.0.1:8443/a\nb",
            "https:\\\\127.0.0.1:8443",
            "file:///etc/passwd",
            "ftp://127.0.0.1",
            "not a url",
            "",
        ] {
            assert!(validate_loopback_base_url(raw).is_err(), "expected refusal for {raw:?}");
        }
        assert!(validate_loopback_base_url(&format!("https://127.0.0.1/{}", "a".repeat(600))).is_err());
    }

    #[test]
    fn no_url_means_no_override_and_nothing_else_is_read() {
        let dir = scratch("unset");
        let env = Env::from_pairs([
            (TEST_UPDATER_CERT_VAR, dir.join("missing.pem").to_string_lossy().into_owned()),
            (TEST_UPDATER_KEY_VAR, "not a key".to_owned()),
            (TEST_UPDATER_OS_VAR, "1.0".to_owned()),
        ]);
        assert_eq!(FixtureOverride::from_env(&env).unwrap(), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_full_fixture_points_the_config_at_loopback_with_its_key_root_and_os() {
        let dir = scratch("full");
        let pem = dir.join("root.pem");
        std::fs::write(&pem, b"-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n").unwrap();
        let key_file = dir.join("public.key");
        std::fs::write(&key_file, format!("{KEY_B64}\n")).unwrap();
        let env = Env::from_pairs([
            (TEST_UPDATER_URL_VAR, "https://127.0.0.1:54321/".to_owned()),
            (TEST_UPDATER_CERT_VAR, pem.to_string_lossy().into_owned()),
            (TEST_UPDATER_KEY_VAR, key_file.to_string_lossy().into_owned()),
            (TEST_UPDATER_OS_VAR, "10.15".to_owned()),
        ]);
        let fixture = FixtureOverride::from_env(&env).unwrap().unwrap();
        let mut config =
            UpdaterConfig::new(dir.clone(), "4.0.0-alpha.6", InstallKind::DevOrCandidate { reason: "test".to_owned() });
        fixture.apply(&mut config);
        assert_eq!(config.feed_base_url, "https://127.0.0.1:54321");
        assert_eq!(config.release_download_prefix, "https://127.0.0.1:54321/releases/download");
        assert!(config.extra_root_pem.as_deref().unwrap().starts_with(b"-----BEGIN CERTIFICATE-----"));
        assert_eq!(config.trusted_keys.len(), 1);
        assert_eq!(config.trusted_keys[0].id, DEFAULT_KEY_ID);
        assert_eq!(config.trusted_keys[0].public_key_b64, KEY_B64);
        assert_eq!(config.current_os.as_deref(), Some("10.15"));

        // The key may also be given as its base64 text.
        let env = Env::from_pairs([
            (TEST_UPDATER_URL_VAR, "https://localhost:1".to_owned()),
            (TEST_UPDATER_KEY_VAR, KEY_B64.to_owned()),
        ]);
        let fixture = FixtureOverride::from_env(&env).unwrap().unwrap();
        assert_eq!(fixture.public_key_b64.as_deref(), Some(KEY_B64));
        assert_eq!(fixture.extra_root_pem, None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_bad_url_key_or_oversized_root_refuses_the_whole_fixture() {
        let dir = scratch("bad");
        let env = Env::from_pairs([(TEST_UPDATER_URL_VAR, "https://example.com")]);
        assert!(FixtureOverride::from_env(&env).is_err());

        let env = Env::from_pairs([(TEST_UPDATER_URL_VAR, "https://127.0.0.1:1"), (TEST_UPDATER_KEY_VAR, "c2hvcnQ=")]);
        assert!(FixtureOverride::from_env(&env).is_err(), "a key that is not 32 bytes");

        let big = dir.join("big.pem");
        std::fs::write(&big, vec![b'A'; 64 * 1024 + 1]).unwrap();
        let env = Env::from_pairs([
            (TEST_UPDATER_URL_VAR, "https://127.0.0.1:1".to_owned()),
            (TEST_UPDATER_CERT_VAR, big.to_string_lossy().into_owned()),
        ]);
        let err = FixtureOverride::from_env(&env).unwrap_err();
        assert!(err.contains("larger than"), "{err}");

        let env = Env::from_pairs([
            (TEST_UPDATER_URL_VAR, "https://127.0.0.1:1".to_owned()),
            (TEST_UPDATER_CERT_VAR, dir.join("missing.pem").to_string_lossy().into_owned()),
        ]);
        assert!(FixtureOverride::from_env(&env).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_direct_relaunch_is_asked_for_only_with_1() {
        assert!(direct_relaunch_requested(&Env::from_pairs([(TEST_UPDATER_DIRECT_RELAUNCH_VAR, "1")])));
        for other in ["0", "true", "", " 1"] {
            assert!(
                !direct_relaunch_requested(&Env::from_pairs([(TEST_UPDATER_DIRECT_RELAUNCH_VAR, other)])),
                "{other:?}"
            );
        }
        assert!(!direct_relaunch_requested(&Env::from_pairs::<&str, &str>([])));
    }
}
