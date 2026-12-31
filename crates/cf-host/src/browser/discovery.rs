//! Host-private browser runtime discovery, Node/npm checks, exact `browsers.json` Chromium
//! revision matching, OS vendor-signature provenance verification, and persistent profile binding
//! metadata (`BCU-08`, `m-5361`, `m-5423`).

use std::collections::HashMap;
use std::ffi::OsString;
use std::hash::Hash;
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
use std::io::Read as _;
use std::path::{Path, PathBuf};
#[cfg(any(target_os = "macos", windows))]
use std::sync::mpsc;
use std::sync::{Mutex, MutexGuard, OnceLock};
#[cfg(any(target_os = "macos", windows))]
use std::time::Instant;
use std::time::{Duration, UNIX_EPOCH};

use cf_base::env::Env;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use super::process::write_private_file_atomic;
use super::sanitize::verify_path_under_root;

/// Minimum supported Node.js major version for ConsensFlow's host-private browser adapter.
pub const MIN_NODE_MAJOR_VERSION: u32 = 20;

/// The first Google Chrome that lets its owner switch on remote debugging for a normal profile.
pub const MIN_CHROME_MAJOR_VERSION: u32 = 144;

/// The only browser for signed-in pages.
pub(crate) const GOOGLE_CHROME: &str = "Google Chrome";

const INSTALL_CHROME: &str = "Install Google Chrome on this host to use signed-in pages.";
const UPDATE_CHROME: &str = "Update Google Chrome on this host to version 144 or newer.";

/// Honest notice about the browser for signed-in pages, after its version.
pub(crate) const VENDOR_SIGNED_NOTICE: &str =
    "Runs in ConsensFlow's isolated host profile directory (never touches personal browser profiles).";

/// Non-secret profile binding metadata filename stored inside `<browser_root>/host-profile/`.
pub const BROWSER_BINDING_FILE: &str = ".cf4-browser-binding.json";

/// Error surfaced whenever an existing profile directory has non-marker state but is missing
/// `.cf4-browser-binding.json` (never silently rebound).
const MISSING_BINDING_METADATA_ERR: &str =
    "saved CF4 browser profile is missing its browser binding metadata; clear the saved CF4 browser profile and sign in again";

/// Bounded timeout for offline vendor browser code-signature verification commands.
#[cfg(any(target_os = "macos", windows))]
const VENDOR_VERIFY_TIMEOUT: Duration = Duration::from_secs(5);

/// Bounded timeout for lightweight Node and Chrome version checks.
const VERSION_CHECK_TIMEOUT: Duration = Duration::from_secs(2);

/// Verified vendor-signed production browser identity proven by OS provenance checks (never guessed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VerifiedVendorBrowser {
    pub label: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NodeIssue {
    Missing,
    TooOld { detected: String },
    Invalid,
}

/// Resolved `npm` runner for Choice B provisioning (`m-5361`, `m-5376`).
///
/// On Windows, `npm.ps1` is NEVER selected or launched (`CreateProcess` cannot run `.ps1` files).
/// Instead, Windows prefers invoking `<node_exe> <npm-cli.js>` directly (zero `cmd.exe`/PowerShell
/// issues in SSH Session 0 and Session 1), falling back to `npm.cmd` launched via `cmd.exe /D /C`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DiscoveredNpm {
    /// Direct Node execution: `<node> <npm-cli.js> <args...>`.
    NodeCliScript(PathBuf),
    /// Direct executable (`npm` on Unix, `npm.exe` on Windows).
    Executable(PathBuf),
    /// Windows batch shim (`npm.cmd` / `npm.bat`) launched via `cmd.exe /D /C <shim> <args...>`.
    WindowsCmd(PathBuf),
}

/// Discovered local host-private runtime artifacts.
#[derive(Debug, Clone)]
pub(crate) struct DiscoveredRuntime {
    pub browser_root: PathBuf,
    pub node_bin: Option<PathBuf>,
    pub node_version: Option<String>,
    pub node_issue: Option<NodeIssue>,
    pub npm_runner: Option<DiscoveredNpm>,
    #[cfg(test)]
    pub adapter_script_override: Option<PathBuf>,
    pub playwright_module: Option<PathBuf>,
    pub installed_playwright_version: Option<String>,
    pub lighthouse_module: Option<PathBuf>,
    pub installed_lighthouse_version: Option<String>,
    pub expected_chromium_revision: Option<String>,
    pub installed_chromium_revision: Option<String>,
    pub revision_mismatch: bool,
    pub browser_executable: Option<PathBuf>,
    pub browser_version: Option<String>,
}

impl DiscoveredRuntime {
    #[cfg(test)]
    pub(crate) fn test_adapter_script(&self) -> Option<&Path> {
        self.adapter_script_override.as_deref()
    }

    #[cfg(not(test))]
    pub(crate) fn test_adapter_script(&self) -> Option<&Path> {
        None
    }
}

/// The Google Chrome that signed-in pages use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SignedInChrome {
    pub executable: PathBuf,
    pub major: u32,
}

/// Why this host has no browser for signed-in pages, and what its owner can do about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NoSignedInChrome {
    /// The browser the saved profile belongs to, when that is not Google Chrome.
    pub profile_of: Option<String>,
    pub message: String,
}

impl NoSignedInChrome {
    pub(crate) fn not_installed() -> Self {
        Self { profile_of: None, message: INSTALL_CHROME.to_owned() }
    }
}

/// Non-secret record of the browser a saved profile belongs to, in
/// `<browser_root>/host-profile/.cf4-browser-binding.json`. Another browser never opens the profile.
/// Records of older versions have more fields.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BrowserProfileBinding {
    version: u32,
    product_label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct BinaryMetaKey {
    path: PathBuf,
    len: u64,
    mtime_ns: u128,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct VendorCacheKey {
    original: PathBuf,
    canon: PathBuf,
    len: u64,
    mtime_ns: u128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NodeVersionCheck {
    Supported { raw: String },
    TooOld { raw: String },
    Invalid,
}

fn node_version_cache() -> &'static CheckCache<BinaryMetaKey, NodeVersionCheck> {
    static CACHE: OnceLock<CheckCache<BinaryMetaKey, NodeVersionCheck>> = OnceLock::new();
    CACHE.get_or_init(CheckCache::default)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct VendorInfo {
    browser: VerifiedVendorBrowser,
    chrome_major: Option<u32>,
}

fn vendor_signature_cache() -> &'static CheckCache<VendorCacheKey, Option<VendorInfo>> {
    static CACHE: OnceLock<CheckCache<VendorCacheKey, Option<VendorInfo>>> = OnceLock::new();
    CACHE.get_or_init(CheckCache::default)
}

/// What one look at a program found out.
#[derive(Debug, PartialEq, Eq)]
enum Checked<T> {
    /// It stays true until the program's file changes.
    Confirmed(T),
    /// A step of the check did not start, took too long, or was ended by a signal. This is the
    /// answer for now only: the next caller looks again.
    Transient(T),
}

/// Answers of [`Checked::Confirmed`] checks, each for one state of a program's file.
struct CheckCache<K, T>(Mutex<HashMap<K, T>>);

impl<K, T> Default for CheckCache<K, T> {
    fn default() -> Self {
        Self(Mutex::new(HashMap::new()))
    }
}

impl<K: Eq + Hash, T: Clone> CheckCache<K, T> {
    const MOST: usize = 128;

    fn get_or_check(&self, key: K, check: impl FnOnce(&K) -> Checked<T>) -> T {
        if let Some(known) = self.entries().get(&key) {
            return known.clone();
        }
        // Without the lock: other programs are not kept waiting for this one.
        match check(&key) {
            Checked::Confirmed(answer) => {
                self.insert(key, answer.clone());
                answer
            }
            Checked::Transient(answer) => answer,
        }
    }

    fn insert(&self, key: K, answer: T) {
        let mut entries = self.entries();
        if entries.len() >= Self::MOST {
            entries.clear();
        }
        entries.insert(key, answer);
    }

    fn entries(&self) -> MutexGuard<'_, HashMap<K, T>> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

fn binary_meta_key(path: &Path) -> Option<BinaryMetaKey> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime_ns = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
    Some(BinaryMetaKey { path: path.to_path_buf(), len: meta.len(), mtime_ns })
}

fn vendor_cache_key(path: &Path) -> Option<VendorCacheKey> {
    let canon = std::fs::canonicalize(path).ok()?;
    let meta = std::fs::metadata(&canon).ok()?;
    if !meta.is_file() || meta.len() == 0 {
        return None;
    }
    let mtime_ns = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
    Some(VendorCacheKey { original: path.to_path_buf(), canon, len: meta.len(), mtime_ns })
}

/// Returns `true` iff `path` is an existing regular file with non-zero byte length.
pub(crate) fn is_nonempty_file(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() > 0)
}

/// Returns `true` iff `path` is an existing non-empty executable file (verifying Unix execute bits
/// `mode & 0o111 != 0` so non-executable binaries fail `probe_in_env` and invalidate cached `Working`).
pub(crate) fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() || meta.len() == 0 {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        (meta.permissions().mode() & 0o111) != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

pub(crate) fn hash_file_meta(hasher: &mut Sha256, label: &str, path: Option<&Path>) {
    hasher.update(label.as_bytes());
    hasher.update(b":");
    match path {
        Some(p) => {
            hasher.update(p.to_string_lossy().as_bytes());
            if let Ok(meta) = std::fs::metadata(p) {
                hasher.update(b"|len=");
                hasher.update(meta.len().to_le_bytes());
                if let Ok(mtime) =
                    meta.modified().and_then(|t| t.duration_since(UNIX_EPOCH).map_err(std::io::Error::other))
                {
                    hasher.update(b"|mtime=");
                    hasher.update(mtime.as_nanos().to_le_bytes());
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt as _;
                    let exec_bits = meta.permissions().mode() & 0o111;
                    hasher.update(b"|exec=");
                    hasher.update(exec_bits.to_le_bytes());
                }
                #[cfg(not(unix))]
                {
                    hasher.update(if is_executable_file(p) { b"|exec=1" } else { b"|exec=0" });
                }
            }
        }
        None => hasher.update(b"missing"),
    }
    hasher.update(b"\n");
}

// ---------------------------------------------------------------------------
// Offline Vendor Provenance Verification (`VerifiedVendorBrowser`)
// ---------------------------------------------------------------------------

/// What a program wrote to both streams. `None` when it did not start, did not end by itself within
/// `limit`, or could not be read whole.
#[cfg(any(target_os = "macos", windows))]
fn run_program_capture_within(program: &cf_process::Program, limit: Duration) -> Option<cf_process::Finished> {
    const MAX_CAPTURE_BYTES: usize = 64 * 1024;
    let mut child = program.spawn_piped_all().ok()?;
    drop(child.stdin.take());
    let spawn_reader = |stream: Option<Box<dyn std::io::Read + Send>>| {
        let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(1);
        if let Some(mut reader) = stream {
            let _ = std::thread::Builder::new().name("cf-browser-sig-read".to_owned()).spawn(move || {
                let mut out = Vec::new();
                let mut buf = [0u8; 4096];
                while let Ok(n @ 1..) = reader.read(&mut buf) {
                    let rem = MAX_CAPTURE_BYTES.saturating_sub(out.len());
                    if rem > 0 {
                        out.extend_from_slice(&buf[..n.min(rem)]);
                    }
                }
                let _ = tx.send(out);
            });
        } else {
            let _ = tx.send(Vec::new());
        }
        rx
    };
    let out_rx = spawn_reader(child.stdout.take().map(|s| Box::new(s) as Box<dyn std::io::Read + Send>));
    let err_rx = spawn_reader(child.stderr.take().map(|s| Box::new(s) as Box<dyn std::io::Read + Send>));
    let deadline = Instant::now() + limit;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    let whole = |stream: mpsc::Receiver<Vec<u8>>| {
        stream.recv_timeout(deadline.saturating_duration_since(Instant::now()).min(Duration::from_millis(500))).ok()
    };
    Some(cf_process::Finished { code: Some(status.code()?), stdout: whole(out_rx)?, stderr: whole(err_rx)? })
}

/// What a program printed. `None` when it did not start, did not end by itself within `limit`, or
/// could not be read whole.
fn printed_by(program: &cf_process::Program, limit: Duration) -> Option<cf_process::Finished> {
    program.printed_within(limit).ok()?.filter(|done| done.code.is_some())
}

/// Verifies macOS `codesign -dv --verbose=2` metadata: requires Apple Developer ID chain,
/// NOT `Signature=adhoc`, AND an exact paired `(TeamIdentifier, Identifier)` for Chrome, Edge,
/// or Brave. Signed non-browser apps (e.g. Microsoft Teams `com.microsoft.teams2`) return `None`.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn parse_macos_codesign_output(output: &str) -> Option<VerifiedVendorBrowser> {
    const TRUSTED_BROWSERS: &[(&str, &str, &str)] = &[
        ("EQHXZ8M8AV", "com.google.Chrome", "Google Chrome"),
        ("UBF8T346G9", "com.microsoft.edgemac", "Microsoft Edge"),
        ("KL8N8XSYF4", "com.brave.Browser", "Brave Browser"),
    ];
    let mut has_dev_id_ca = false;
    let mut has_apple_root_ca = false;
    let mut team_id: Option<&str> = None;
    let mut identifier: Option<&str> = None;

    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line == "Signature=adhoc" {
            return None;
        }
        if line == "Authority=Developer ID Certification Authority" {
            has_dev_id_ca = true;
        } else if line == "Authority=Apple Root CA" {
            has_apple_root_ca = true;
        } else if let Some(team) = line.strip_prefix("TeamIdentifier=") {
            let trimmed = team.trim();
            if team_id.is_some_and(|prev| prev != trimmed) {
                return None;
            }
            team_id = Some(trimmed);
        } else if let Some(ident) = line.strip_prefix("Identifier=") {
            let trimmed = ident.trim();
            if identifier.is_some_and(|prev| prev != trimmed) {
                return None;
            }
            identifier = Some(trimmed);
        }
    }

    if !(has_dev_id_ca && has_apple_root_ca) {
        return None;
    }
    let (team, ident) = (team_id?, identifier?);
    TRUSTED_BROWSERS
        .iter()
        .find(|&&(t, id, _)| t == team && id == ident)
        .map(|&(_, _, label)| VerifiedVendorBrowser { label })
}

/// Extracts the exact X.500 `CN` attribute value from an Authenticode certificate subject
/// (supporting both unquoted `CN=Google LLC, O=...` and quoted `CN="Brave Software, Inc.", O=...`).
#[cfg(any(windows, test))]
fn extract_x500_cn(subject: &str) -> Option<String> {
    let mut rest = subject.trim();
    while !rest.is_empty() {
        let trimmed = rest.trim_start_matches(|c: char| c == ',' || c.is_whitespace());
        if trimmed.is_empty() {
            break;
        }
        let (key, after_eq) = trimmed.split_once('=')?;
        let after_eq = after_eq.trim_start();
        let (val, next) = if let Some(quoted) = after_eq.strip_prefix('"') {
            let end_quote = quoted.find('"')?;
            (&quoted[..end_quote], &quoted[end_quote + 1..])
        } else {
            match after_eq.find(',') {
                Some(idx) => (after_eq[..idx].trim_end(), &after_eq[idx + 1..]),
                None => (after_eq.trim_end(), ""),
            }
        };
        if key.trim().eq_ignore_ascii_case("CN") {
            return Some(val.to_owned());
        }
        rest = next;
    }
    None
}

/// Verifies offline Windows PowerShell `Get-AuthenticodeSignature` + `VersionInfo` metadata:
/// requires `Status=Valid` AND exact allowlisted `(CN, OriginalFilename, ProductName)` for
/// Google Chrome, Microsoft Edge, or Brave Browser. Signed non-browser apps (Teams), Chrome for
/// Testing, Edge WebView2 Runtime, and renamed binaries return `None`.
#[cfg(any(windows, test))]
pub(crate) fn parse_windows_authenticode_output(stdout: &str) -> Option<VerifiedVendorBrowser> {
    let mut status: Option<&str> = None;
    let mut subject: Option<&str> = None;
    let mut original_filename: Option<&str> = None;
    let mut product_name: Option<&str> = None;

    for raw_line in stdout.lines() {
        let line = raw_line.trim();
        if let Some(v) = line.strip_prefix("Status=") {
            let trimmed = v.trim();
            if status.is_some_and(|prev| prev != trimmed) {
                return None;
            }
            status = Some(trimmed);
        } else if let Some(v) = line.strip_prefix("Subject=") {
            let trimmed = v.trim();
            if subject.is_some_and(|prev| prev != trimmed) {
                return None;
            }
            subject = Some(trimmed);
        } else if let Some(v) = line.strip_prefix("OriginalFilename=") {
            let trimmed = v.trim();
            if original_filename.is_some_and(|prev| prev != trimmed) {
                return None;
            }
            original_filename = Some(trimmed);
        } else if let Some(v) = line.strip_prefix("ProductName=") {
            let trimmed = v.trim();
            if product_name.is_some_and(|prev| prev != trimmed) {
                return None;
            }
            product_name = Some(trimmed);
        }
    }

    if !status?.eq_ignore_ascii_case("Valid") {
        return None;
    }
    let cn = extract_x500_cn(subject?)?;
    let orig_name = original_filename?;
    let product = product_name?;

    if cn == "Google LLC" && orig_name.eq_ignore_ascii_case("chrome.exe") && product == "Google Chrome" {
        Some(VerifiedVendorBrowser { label: "Google Chrome" })
    } else if cn == "Microsoft Corporation"
        && orig_name.eq_ignore_ascii_case("msedge.exe")
        && product == "Microsoft Edge"
    {
        Some(VerifiedVendorBrowser { label: "Microsoft Edge" })
    } else if matches!(cn.as_str(), "Brave Software, Inc." | "Brave Software")
        && orig_name.eq_ignore_ascii_case("brave.exe")
        && matches!(product, "Brave" | "Brave Browser")
    {
        Some(VerifiedVendorBrowser { label: "Brave Browser" })
    } else {
        None
    }
}

#[cfg(any(target_os = "linux", test))]
const LINUX_VENDOR_ELFS: &[(&str, &str)] = &[
    ("/opt/google/chrome/chrome", "Google Chrome"),
    ("/opt/microsoft/msedge/msedge", "Microsoft Edge"),
    ("/opt/brave.com/brave/brave", "Brave Browser"),
];

/// Classifies a canonical Linux ELF path strictly against the three official vendor installation
/// binaries (never accepting arbitrary `/usr/bin/*` ELFs, helper binaries, or shell wrappers).
#[cfg(any(target_os = "linux", test))]
pub(crate) fn classify_linux_vendor_elf_path(canon: &Path) -> Option<VerifiedVendorBrowser> {
    LINUX_VENDOR_ELFS
        .iter()
        .find(|&&(expected, _)| canon == Path::new(expected))
        .map(|&(_, label)| VerifiedVendorBrowser { label })
}

#[cfg(target_os = "linux")]
fn is_root_owned_nonwritable_dir(dir: &Path) -> bool {
    use std::os::unix::fs::MetadataExt as _;

    std::fs::metadata(dir).is_ok_and(|meta| meta.is_dir() && meta.uid() == 0 && (meta.mode() & 0o022) == 0)
}

#[cfg(target_os = "linux")]
fn verify_linux_root_owned_vendor_elf(canon: &Path) -> Option<VerifiedVendorBrowser> {
    use std::os::unix::fs::MetadataExt as _;

    let verified = classify_linux_vendor_elf_path(canon)?;
    let meta = std::fs::symlink_metadata(canon).ok()?;
    if meta.file_type().is_symlink()
        || !meta.is_file()
        || meta.len() < 4
        || meta.uid() != 0
        || (meta.mode() & 0o022) != 0
        || (meta.mode() & 0o111) == 0
    {
        return None;
    }
    if canon.parent().is_none_or(|p| !is_root_owned_nonwritable_dir(p)) {
        return None;
    }
    let mut file = std::fs::File::open(canon).ok()?;
    let mut magic = [0u8; 4];
    (file.read_exact(&mut magic).is_ok() && &magic == b"\x7fELF").then_some(verified)
}

/// Verifies a Linux vendor browser binary strictly as a direct root-owned non-writable official
/// vendor ELF (`/opt/google/chrome/chrome`, `/opt/microsoft/msedge/msedge`, or
/// `/opt/brave.com/brave/brave`). Never trusts or executes shell launcher scripts.
#[cfg(target_os = "linux")]
fn verify_linux_vendor_binary(original_path: &Path, canon: &Path) -> Option<VerifiedVendorBrowser> {
    use std::os::unix::fs::MetadataExt as _;

    // Reject symlinks outside root-owned non-writable directories; bind and launch the verified ELF directly.
    if let Ok(orig_meta) = std::fs::symlink_metadata(original_path) {
        if orig_meta.file_type().is_symlink()
            && (orig_meta.uid() != 0 || original_path.parent().is_none_or(|p| !is_root_owned_nonwritable_dir(p)))
        {
            return None;
        }
    }
    verify_linux_root_owned_vendor_elf(canon)
}

/// Checks that `path` is Google Chrome in a version that signed-in pages can use.
pub(crate) fn check_google_chrome(path: &Path) -> Result<SignedInChrome, NoSignedInChrome> {
    let info = vendor_info(path)
        .filter(|info| info.browser.label == GOOGLE_CHROME)
        .ok_or_else(NoSignedInChrome::not_installed)?;
    match info.chrome_major {
        Some(major) if major >= MIN_CHROME_MAJOR_VERSION => {
            Ok(SignedInChrome { executable: path.to_path_buf(), major })
        }
        _ => Err(NoSignedInChrome { profile_of: None, message: UPDATE_CHROME.to_owned() }),
    }
}

/// Offline, file-metadata-cached vendor provenance verification for production Chromium browsers
/// (Google Chrome, Microsoft Edge, Brave Browser). Proves BOTH signer AND browser product identity;
/// never trusts unsigned scripts, arbitrary binaries, or non-browser signed apps (e.g. Teams).
fn vendor_info(path: &Path) -> Option<VendorInfo> {
    vendor_signature_cache()
        .get_or_check(vendor_cache_key(path)?, |key| verify_vendor_signed_browser_uncached(&key.original, &key.canon))
}

#[cfg(any(target_os = "macos", target_os = "linux", windows, test))]
fn parse_chrome_major(version: &str) -> Option<u32> {
    let version = version.trim();
    let version = version.strip_prefix("Google Chrome ").unwrap_or(version);
    let (major, rest) = version.split_once('.')?;
    if !major.bytes().all(|b| b.is_ascii_digit())
        || !rest.split('.').all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    major.parse().ok().filter(|n| *n > 0)
}

/// The version of the verified Google Chrome at `canon`.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn read_chrome_major(canon: &Path) -> Checked<Option<u32>> {
    #[cfg(target_os = "macos")]
    let program = {
        let Some(contents) = canon.parent().and_then(Path::parent) else {
            return Checked::Confirmed(None);
        };
        cf_process::Program::new("/usr/bin/plutil")
            .args(["-extract", "CFBundleShortVersionString", "raw"])
            .arg(contents.join("Info.plist"))
    };
    // Only the verified, root-owned Chrome ELF reaches here, never a launcher script.
    #[cfg(target_os = "linux")]
    let program = cf_process::Program::new(canon).arg("--version");
    chrome_major_printed_by(&program, VERSION_CHECK_TIMEOUT)
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn chrome_major_printed_by(program: &cf_process::Program, limit: Duration) -> Checked<Option<u32>> {
    match printed_by(program, limit) {
        Some(done) if done.success() => Checked::Confirmed(parse_chrome_major(&String::from_utf8_lossy(&done.stdout))),
        Some(_) => Checked::Confirmed(None),
        None => Checked::Transient(None),
    }
}

#[cfg(any(windows, test))]
fn windows_chrome_major(stdout: &str) -> Option<u32> {
    let version = stdout.lines().find_map(|line| line.trim().strip_prefix("ProductVersion="))?;
    parse_chrome_major(version)
}

fn verify_vendor_signed_browser_uncached(original: &Path, canon: &Path) -> Checked<Option<VendorInfo>> {
    #[cfg(target_os = "macos")]
    let browser = {
        let _ = original;
        let verify = cf_process::Program::new("/usr/bin/codesign").args(["--verify", "--"]).arg(canon);
        match verify.outcome_within(VENDOR_VERIFY_TIMEOUT) {
            cf_process::CommandOutcome::Exited(Some(0)) => {}
            cf_process::CommandOutcome::Exited(Some(_)) => return Checked::Confirmed(None),
            _ => return Checked::Transient(None),
        }
        let prog = cf_process::Program::new("/usr/bin/codesign").args(["-dv", "--verbose=2", "--"]).arg(canon);
        let Some(finished) = run_program_capture_within(&prog, VENDOR_VERIFY_TIMEOUT) else {
            return Checked::Transient(None);
        };
        if !finished.success() {
            return Checked::Confirmed(None);
        }
        let mut combined = String::from_utf8_lossy(&finished.stdout).into_owned();
        combined.push('\n');
        combined.push_str(&String::from_utf8_lossy(&finished.stderr));
        parse_macos_codesign_output(&combined)
    };
    #[cfg(target_os = "linux")]
    let browser = verify_linux_vendor_binary(original, canon);
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let Some(browser) = browser else { return Checked::Confirmed(None) };
        let info = |chrome_major| Some(VendorInfo { browser, chrome_major });
        if browser.label != GOOGLE_CHROME {
            return Checked::Confirmed(info(None));
        }
        match read_chrome_major(canon) {
            Checked::Confirmed(major) => Checked::Confirmed(info(major)),
            Checked::Transient(major) => Checked::Transient(info(major)),
        }
    }
    #[cfg(windows)]
    {
        let _ = original;
        let script = r#"& { $p = $env:CF4_VERIFY_VENDOR_PATH; $s = Get-AuthenticodeSignature -LiteralPath $p; $item = Get-Item -LiteralPath $p -ErrorAction Stop; $vi = $item.VersionInfo; if ($s -and $s.Status -eq 'Valid' -and $s.SignerCertificate -and $s.SignerCertificate.Subject -and $vi -and $vi.OriginalFilename) { [Console]::Out.WriteLine('Status=' + $s.Status); [Console]::Out.WriteLine('Subject=' + $s.SignerCertificate.Subject); [Console]::Out.WriteLine('OriginalFilename=' + $vi.OriginalFilename); [Console]::Out.WriteLine('ProductName=' + $vi.ProductName); [Console]::Out.WriteLine('ProductVersion=' + $vi.ProductVersion) } else { exit 1 } }"#;
        let prog = cf_process::Program::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .env("CF4_VERIFY_VENDOR_PATH", canon);
        let Some(finished) = run_program_capture_within(&prog, VENDOR_VERIFY_TIMEOUT) else {
            return Checked::Transient(None);
        };
        if !finished.success() {
            return Checked::Confirmed(None);
        }
        let stdout = String::from_utf8_lossy(&finished.stdout);
        Checked::Confirmed(parse_windows_authenticode_output(&stdout).map(|browser| {
            let chrome_major = if browser.label == GOOGLE_CHROME { windows_chrome_major(&stdout) } else { None };
            VendorInfo { browser, chrome_major }
        }))
    }
    #[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
    {
        let _ = (original, canon);
        Checked::Confirmed(None)
    }
}

/// Finds the installed Google Chrome for signed-in pages. Never touches personal browser profiles;
/// only locates the verified program.
pub(crate) fn discover_google_chrome(env: &Env) -> Result<SignedInChrome, NoSignedInChrome> {
    let mut problem = NoSignedInChrome::not_installed();
    for candidate in google_chrome_candidates(env) {
        match check_google_chrome(&candidate) {
            Ok(chrome) => return Ok(chrome),
            // A Chrome that is too old says more than a place without one.
            Err(found) if found.message == UPDATE_CHROME => problem = found,
            Err(_) => {}
        }
    }
    Err(problem)
}

fn google_chrome_candidates(env: &Env) -> Vec<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        [Some(PathBuf::from("/Applications")), env.user_home().map(|home| home.join("Applications"))]
            .into_iter()
            .flatten()
            .map(|root| root.join("Google Chrome.app/Contents/MacOS/Google Chrome"))
            .collect()
    }
    #[cfg(windows)]
    {
        ["PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"]
            .into_iter()
            .filter_map(|root| env.path(root))
            .map(|root| root.join("Google").join("Chrome").join("Application").join("chrome.exe"))
            .collect()
    }
    #[cfg(target_os = "linux")]
    {
        let _ = env;
        // Only the verified root-owned vendor ELF, never a shell wrapper.
        LINUX_VENDOR_ELFS
            .iter()
            .filter(|(_, label)| *label == GOOGLE_CHROME)
            .map(|(elf, _)| PathBuf::from(elf))
            .collect()
    }
    #[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
    {
        let _ = env;
        Vec::new()
    }
}

// ---------------------------------------------------------------------------
// Node >= 20 Verification & Platform-Safe `npm` Discovery
// ---------------------------------------------------------------------------

/// Parses a `node --version` output line (e.g. `v20.11.0`, `22.4.1`) into `(major, normalized)`.
fn parse_node_version(stdout: &str) -> Option<(u32, String)> {
    let first = stdout.lines().map(str::trim).find(|l| !l.is_empty())?;
    let stripped = first.strip_prefix('v').or_else(|| first.strip_prefix('V')).unwrap_or(first);
    let mut parts = stripped.split('.');
    let major_str = parts.next()?;
    let minor_str = parts.next()?;
    if major_str.is_empty() || !major_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if minor_str.is_empty() || !minor_str.bytes().next().is_some_and(|b| b.is_ascii_digit()) {
        return None;
    }
    let major: u32 = major_str.parse().ok()?;
    Some((major, format!("v{stripped}")))
}

/// Verifies `path` is a real Node.js `>= 20` executable via a bounded `node --version` check,
/// whose confirmed answers are cached in-memory by `(path, len, mtime_ns)`.
pub(crate) fn check_node_version(path: &Path) -> NodeVersionCheck {
    let Some(key) = binary_meta_key(path) else {
        return NodeVersionCheck::Invalid;
    };
    node_version_cache().get_or_check(key, |key| node_version_printed_by(&key.path, VERSION_CHECK_TIMEOUT))
}

fn node_version_printed_by(path: &Path, limit: Duration) -> Checked<NodeVersionCheck> {
    let Some(done) = printed_by(&cf_process::Program::new(path).arg("--version"), limit) else {
        return Checked::Transient(NodeVersionCheck::Invalid);
    };
    let version = if done.success() { parse_node_version(&String::from_utf8_lossy(&done.stdout)) } else { None };
    Checked::Confirmed(match version {
        Some((major, raw)) if major >= MIN_NODE_MAJOR_VERSION => NodeVersionCheck::Supported { raw },
        Some((_, raw)) => NodeVersionCheck::TooOld { raw },
        None => NodeVersionCheck::Invalid,
    })
}

pub(crate) fn node_manual_prerequisite(issue: Option<&NodeIssue>) -> String {
    match issue {
        Some(NodeIssue::TooOld { detected }) => {
            format!(
                "Upgrade Node.js from {detected} to Node.js {MIN_NODE_MAJOR_VERSION} or newer (including npm) on this host."
            )
        }
        _ => format!("Install Node.js {MIN_NODE_MAJOR_VERSION} or newer (including npm) on this host."),
    }
}

pub(crate) fn npm_manual_prerequisite() -> String {
    npm_needed_to("set up its browser runtime")
}

pub(crate) fn npm_manual_prerequisite_for_lighthouse() -> String {
    npm_needed_to("install Lighthouse")
}

fn npm_needed_to(purpose: &str) -> String {
    format!(
        "Install npm alongside Node.js {MIN_NODE_MAJOR_VERSION} or newer on this host so ConsensFlow can {purpose} automatically."
    )
}

fn path_has_ext_ci(path: &Path, expected: &str) -> bool {
    path.extension().and_then(std::ffi::OsStr::to_str).is_some_and(|ext| ext.eq_ignore_ascii_case(expected))
}

fn classify_npm_candidate(path: &Path, is_windows: bool) -> Option<DiscoveredNpm> {
    // NEVER pick or launch PowerShell `.ps1` shims (not directly executable by CreateProcess).
    if path_has_ext_ci(path, "ps1") {
        return None;
    }
    if path_has_ext_ci(path, "js") || path_has_ext_ci(path, "cjs") || path_has_ext_ci(path, "mjs") {
        return is_nonempty_file(path).then(|| DiscoveredNpm::NodeCliScript(path.to_path_buf()));
    }
    if is_windows {
        if path_has_ext_ci(path, "cmd") || path_has_ext_ci(path, "bat") {
            return is_nonempty_file(path).then(|| DiscoveredNpm::WindowsCmd(path.to_path_buf()));
        }
        if path_has_ext_ci(path, "exe") {
            return is_nonempty_file(path).then(|| DiscoveredNpm::Executable(path.to_path_buf()));
        }
        // Reject bare extensionless POSIX `npm` shell shims on Windows.
        return None;
    }
    is_executable_file(path).then(|| DiscoveredNpm::Executable(path.to_path_buf()))
}

fn find_npm_cli_script_in_dir(dir: &Path) -> Option<PathBuf> {
    let direct = dir.join("node_modules").join("npm").join("bin").join("npm-cli.js");
    if is_nonempty_file(&direct) {
        return Some(direct);
    }
    if let Some(parent) = dir.parent() {
        let unix_layout = parent.join("lib").join("node_modules").join("npm").join("bin").join("npm-cli.js");
        if is_nonempty_file(&unix_layout) {
            return Some(unix_layout);
        }
    }
    None
}

/// Discovers `npm` for the current platform (`m-5361`, `m-5376`).
pub(crate) fn find_npm_runner(
    npm_override: Option<&Path>,
    node_bin: Option<&Path>,
    env: &Env,
) -> Option<DiscoveredNpm> {
    find_npm_runner_for_platform(npm_override, node_bin, env, cfg!(windows))
}

/// Platform-parameterized `npm` discovery enabling deterministic Windows x64 unit tests on any host:
/// - NEVER picks `npm.ps1`.
/// - On Windows, prefers `<node_dir>/node_modules/npm/bin/npm-cli.js` (invoked directly via
///   `<node_exe> <npm-cli.js>` with zero `cmd.exe`/PowerShell), falling back to `npm.cmd` / `npm.exe`.
/// - On Unix, searches explicit overrides, `PATH`, sibling of discovered `node`, and host folders.
pub(crate) fn find_npm_runner_for_platform(
    npm_override: Option<&Path>,
    node_bin: Option<&Path>,
    env: &Env,
    is_windows: bool,
) -> Option<DiscoveredNpm> {
    if let Some(path) = npm_override {
        if let Some(found) = classify_npm_candidate(path, is_windows) {
            return Some(found);
        }
    }
    if let Some(path) = env.path("CF4_BROWSER_NPM") {
        if let Some(found) = classify_npm_candidate(&path, is_windows) {
            return Some(found);
        }
    }

    if is_windows {
        // 1. Prefer `<node_dir>/node_modules/npm/bin/npm-cli.js` right next to the verified `node.exe`.
        if let Some(node_dir) = node_bin.and_then(Path::parent) {
            if let Some(cli_js) = find_npm_cli_script_in_dir(node_dir) {
                return Some(DiscoveredNpm::NodeCliScript(cli_js));
            }
        }

        // 2. Scan candidate directories in precedence order (sibling of node -> PATH -> %APPDATA%\npm -> machine folders),
        //    preferring `npm-cli.js` inside each directory, then `npm.cmd`, then `npm.exe` (NEVER `npm.ps1` or bare POSIX `npm`!).
        let mut dirs: Vec<PathBuf> = Vec::new();
        if let Some(node_dir) = node_bin.and_then(Path::parent) {
            dirs.push(node_dir.to_path_buf());
        }
        if let Some(path_os) = env.os("PATH") {
            for dir in std::env::split_paths(path_os) {
                if !dir.as_os_str().is_empty() && !dirs.contains(&dir) {
                    dirs.push(dir);
                }
            }
        }
        if let Some(appdata) = env.path("APPDATA") {
            let npm_dir = appdata.join("npm");
            if !dirs.contains(&npm_dir) {
                dirs.push(npm_dir);
            }
        }
        for dir in env.machine_folders() {
            if !dirs.contains(dir) {
                dirs.push(dir.clone());
            }
        }

        for dir in &dirs {
            if let Some(cli_js) = find_npm_cli_script_in_dir(dir) {
                return Some(DiscoveredNpm::NodeCliScript(cli_js));
            }
            for name in ["npm.cmd", "npm.bat"] {
                let candidate = dir.join(name);
                if let Some(found) = classify_npm_candidate(&candidate, true) {
                    return Some(found);
                }
            }
            let exe = dir.join("npm.exe");
            if let Some(found) = classify_npm_candidate(&exe, true) {
                return Some(found);
            }
        }
        return None;
    }

    if let Some(path) = cf_base::paths::program_on_path(env.os("PATH"), env.os("PATHEXT"), "npm") {
        if let Some(found) = classify_npm_candidate(&path, false) {
            return Some(found);
        }
    }
    if let Some(parent) = node_bin.and_then(Path::parent) {
        let candidate = parent.join("npm");
        if let Some(found) = classify_npm_candidate(&candidate, false) {
            return Some(found);
        }
    }
    if let Some(path) = crate::found::program(env, "npm") {
        if let Some(found) = classify_npm_candidate(&path, false) {
            return Some(found);
        }
    }
    if let Some(parent) = node_bin.and_then(Path::parent) {
        if let Some(cli_js) = find_npm_cli_script_in_dir(parent) {
            return Some(DiscoveredNpm::NodeCliScript(cli_js));
        }
    }
    None
}

/// Builds the `(program, args)` invocation for a [`DiscoveredNpm`] runner (`CreateProcess`-safe on
/// Windows: invokes `<node> <npm-cli.js>` directly, or `cmd.exe /D /C <npm.cmd>` for batch shims).
pub(crate) fn build_npm_invocation(
    node_bin: &Path,
    npm: &DiscoveredNpm,
    npm_args: Vec<OsString>,
    env: &Env,
) -> (PathBuf, Vec<OsString>) {
    match npm {
        DiscoveredNpm::NodeCliScript(cli_js) => {
            let mut args = Vec::with_capacity(npm_args.len() + 1);
            args.push(cli_js.as_os_str().to_os_string());
            args.extend(npm_args);
            (node_bin.to_path_buf(), args)
        }
        DiscoveredNpm::Executable(exe) => (exe.clone(), npm_args),
        DiscoveredNpm::WindowsCmd(cmd_shim) => {
            let comspec =
                env.path("ComSpec").or_else(|| env.path("COMSPEC")).unwrap_or_else(|| PathBuf::from("cmd.exe"));
            let mut args = Vec::with_capacity(npm_args.len() + 3);
            args.push(OsString::from("/D"));
            args.push(OsString::from("/C"));
            args.push(cmd_shim.as_os_str().to_os_string());
            args.extend(npm_args);
            (comspec, args)
        }
    }
}

// ---------------------------------------------------------------------------
// Playwright Library & Exact `browsers.json` Chromium Revision Matching
// ---------------------------------------------------------------------------

pub(crate) fn read_adjacent_package_version(entry_file: &Path) -> Option<String> {
    let pkg_json = entry_file.parent()?.join("package.json");
    let raw = std::fs::read_to_string(pkg_json).ok()?;
    let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
    val.get("version").and_then(serde_json::Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)
}

pub(crate) const LIGHTHOUSE_COMPLETE: &str = ".cf4-lighthouse-complete";

pub(crate) fn lighthouse_package(prefix: &Path) -> Option<(PathBuf, String)> {
    let core = prefix.join("node_modules/lighthouse/core");
    let module = core.join("index.js");
    if !is_nonempty_file(&module) {
        return None;
    }
    // Lighthouse's package.json is one level above core/index.js.
    Some((module, read_adjacent_package_version(&core)?))
}

/// npm may unpack the main package before its dependencies. Only the host writes
/// the completion marker, after npm exits successfully and staging passes validation.
pub(crate) fn find_lighthouse_module(browser_root: &Path, pinned: &str) -> Option<(PathBuf, String)> {
    let prefix = browser_root.join("lighthouse");
    if std::fs::read_to_string(prefix.join(LIGHTHOUSE_COMPLETE)).ok()? != pinned {
        return None;
    }
    lighthouse_package(&prefix).filter(|(_, version)| version == pinned)
}

/// Reads adjacent `browsers.json` from the discovered `playwright-core` package to determine the
/// exact required full `chromium` revision (e.g. `"1259"`).
pub(crate) fn read_expected_chromium_revision(entry_file: &Path) -> Option<String> {
    let browsers_json = entry_file.parent()?.join("browsers.json");
    let raw = std::fs::read_to_string(browsers_json).ok()?;
    let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let list = val.get("browsers")?.as_array()?;
    for entry in list {
        if entry.get("name").and_then(serde_json::Value::as_str) == Some("chromium") {
            if let Some(rev) =
                entry.get("revision").and_then(serde_json::Value::as_str).map(str::trim).filter(|s| !s.is_empty())
            {
                return Some(rev.to_owned());
            }
        }
    }
    None
}

pub(crate) fn find_playwright_module(browser_root: &Path, env: &Env) -> Option<PathBuf> {
    let mut roots = vec![browser_root.join("runtime")];
    if let Some(cf_home) = env.cf_home() {
        let alt = cf_home.join("runtime").join("browser");
        if !roots.contains(&alt) {
            roots.push(alt);
        }
    }
    for root in roots {
        let nm = root.join("node_modules");
        for pkg in ["playwright-core", "playwright"] {
            for entry in ["index.mjs", "index.js"] {
                let candidate = nm.join(pkg).join(entry);
                if is_nonempty_file(&candidate) {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

pub(crate) fn find_playwright_cli(browser_root: &Path, module_override: Option<&Path>, env: &Env) -> Option<PathBuf> {
    let runtime_cli = browser_root.join("runtime").join("node_modules").join("playwright-core").join("cli.js");
    if is_nonempty_file(&runtime_cli) {
        return Some(runtime_cli);
    }
    let module = module_override
        .filter(|p| is_nonempty_file(p))
        .map(Path::to_path_buf)
        .or_else(|| env.path("CF4_PLAYWRIGHT_MODULE").filter(|p| is_nonempty_file(p)))
        .or_else(|| find_playwright_module(browser_root, env))?;
    let adjacent = module.parent()?.join("cli.js");
    is_nonempty_file(&adjacent).then_some(adjacent)
}

pub(crate) struct ManagedChromiumDiscovery {
    pub executable: Option<PathBuf>,
    pub browser_version: Option<String>,
    pub installed_revision: Option<String>,
    pub revision_mismatch: bool,
}

struct ChromiumCacheEntry {
    revision: Option<String>,
    revision_num: Option<u64>,
    executable: PathBuf,
}

fn highest_cached_revision(entries: &[ChromiumCacheEntry]) -> Option<String> {
    entries
        .iter()
        .filter_map(|e| e.revision.as_ref().map(|r| (e.revision_num.unwrap_or(0), r.clone())))
        .max_by_key(|(num, _)| *num)
        .map(|(_, rev)| rev)
}

pub(crate) fn find_managed_chromium(
    override_exec: Option<&Path>,
    browser_root: &Path,
    env: &Env,
    has_playwright_module: bool,
    expected_revision: Option<&str>,
    skip_revision_check: bool,
) -> ManagedChromiumDiscovery {
    let explicit_exec = override_exec
        .filter(|p| is_executable_file(p))
        .map(Path::to_path_buf)
        .or_else(|| env.path("CF4_BROWSER_EXECUTABLE").filter(|p| is_executable_file(p)));

    if let Some(path) = explicit_exec {
        let installed_rev = extract_revision_from_path(&path);
        let mismatch = !skip_revision_check
            && match expected_revision {
                Some(exp) => installed_rev.as_deref() != Some(exp),
                None => has_playwright_module,
            };
        if mismatch {
            return ManagedChromiumDiscovery {
                executable: None,
                browser_version: None,
                installed_revision: installed_rev,
                revision_mismatch: true,
            };
        }
        return ManagedChromiumDiscovery {
            executable: Some(path),
            browser_version: installed_rev.as_deref().map(|r| format!("chromium-rev-{r}")),
            installed_revision: installed_rev,
            revision_mismatch: false,
        };
    }

    // Search strictly CF4-managed browser dirs and Playwright browser caches (NEVER personal Chrome!).
    let mut cache_dirs = vec![browser_root.join("browsers"), browser_root.join("chromium")];
    if let Some(pw_path) = env.path("PLAYWRIGHT_BROWSERS_PATH").filter(|p| p.as_os_str() != "0") {
        cache_dirs.push(pw_path);
    }
    if let Some(home) = env.user_home() {
        if cfg!(target_os = "macos") {
            cache_dirs.push(home.join("Library").join("Caches").join("ms-playwright"));
        } else if cfg!(target_os = "linux") {
            if let Some(xdg) = env.path("XDG_CACHE_HOME") {
                cache_dirs.push(xdg.join("ms-playwright"));
            }
            cache_dirs.push(home.join(".cache").join("ms-playwright"));
        } else if cfg!(windows) {
            if let Some(local) = env.path("LOCALAPPDATA") {
                cache_dirs.push(local.join("ms-playwright"));
            }
        }
    }

    let mut entries = Vec::new();
    for dir in cache_dirs {
        scan_playwright_chromium_cache(&dir, &mut entries);
    }

    if let Some(expected) = expected_revision {
        if let Some(matched) = entries.iter().find(|e| e.revision.as_deref() == Some(expected)) {
            return ManagedChromiumDiscovery {
                executable: Some(matched.executable.clone()),
                browser_version: Some(format!("chromium-rev-{expected}")),
                installed_revision: Some(expected.to_owned()),
                revision_mismatch: false,
            };
        }
        // Only incompatible revision(s) exist -> surface `RevisionMismatch` instead of launching blindly.
        let best_other = highest_cached_revision(&entries);
        return ManagedChromiumDiscovery {
            executable: None,
            browser_version: None,
            revision_mismatch: best_other.is_some(),
            installed_revision: best_other,
        };
    }

    // When `playwright_module` is installed yet `browsers.json` is missing or unreadable, NEVER
    // guess an unverified Chromium revision or claim `Ready`.
    if has_playwright_module && !skip_revision_check {
        return ManagedChromiumDiscovery {
            executable: None,
            browser_version: None,
            installed_revision: highest_cached_revision(&entries),
            revision_mismatch: true,
        };
    }

    // No `playwright_module` installed yet (or test explicitly opted out): report highest cached build.
    if let Some(best) = entries.iter().max_by_key(|e| (e.revision.is_some(), e.revision_num.unwrap_or(0))) {
        return ManagedChromiumDiscovery {
            executable: Some(best.executable.clone()),
            browser_version: best.revision.as_deref().map(|r| format!("chromium-rev-{r}")),
            installed_revision: best.revision.clone(),
            revision_mismatch: false,
        };
    }

    ManagedChromiumDiscovery {
        executable: None,
        browser_version: None,
        installed_revision: None,
        revision_mismatch: false,
    }
}

fn scan_playwright_chromium_cache(dir: &Path, out: &mut Vec<ChromiumCacheEntry>) {
    if !dir.is_dir() {
        return;
    }
    if let Some(direct) = chromium_binary_in_dir(dir) {
        let rev = extract_revision_from_path(&direct);
        let num = rev.as_deref().and_then(|s| s.parse::<u64>().ok());
        out.push(ChromiumCacheEntry { revision: rev, revision_num: num, executable: direct });
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut rev_entries: Vec<(u64, String, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else { continue };
        // Full Chromium builds only (skip headless_shell so standalone manual login & controlled
        // runs always share the exact same full executable per `eval-bcu-04b`).
        if let Some(rev_str) = name_str.strip_prefix("chromium-") {
            if !rev_str.is_empty() && rev_str.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
                if let Some(bin) = chromium_binary_in_dir(&entry.path()) {
                    let num = rev_str.parse::<u64>().unwrap_or(0);
                    rev_entries.push((num, rev_str.to_owned(), bin));
                }
            }
        }
    }
    rev_entries.sort_by_key(|entry| std::cmp::Reverse(entry.0));
    for (num, rev_str, bin) in rev_entries {
        out.push(ChromiumCacheEntry { revision: Some(rev_str), revision_num: Some(num), executable: bin });
    }
}

fn chromium_binary_in_dir(dir: &Path) -> Option<PathBuf> {
    let rels: &[&[&str]] = if cfg!(target_os = "macos") {
        &[
            &["chrome-mac-arm64", "Google Chrome for Testing.app", "Contents", "MacOS", "Google Chrome for Testing"],
            &["chrome-mac", "Google Chrome for Testing.app", "Contents", "MacOS", "Google Chrome for Testing"],
            &["chrome-mac-arm64", "Chromium.app", "Contents", "MacOS", "Chromium"],
            &["chrome-mac", "Chromium.app", "Contents", "MacOS", "Chromium"],
        ]
    } else if cfg!(target_os = "linux") {
        &[&["chrome-linux64", "chrome"], &["chrome-linux", "chrome"], &["chrome-linux-arm64", "chrome"]]
    } else if cfg!(windows) {
        &[&["chrome-win64", "chrome.exe"], &["chrome-win", "chrome.exe"]]
    } else {
        &[]
    };

    for parts in rels {
        let candidate = parts.iter().fold(dir.to_path_buf(), |acc, p| acc.join(p));
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn extract_revision_from_path(executable: &Path) -> Option<String> {
    for ancestor in executable.ancestors().take(6) {
        if let Some(name) = ancestor.file_name().and_then(std::ffi::OsStr::to_str) {
            if let Some(rev) = name.strip_prefix("chromium-") {
                if !rev.is_empty() {
                    return Some(rev.to_owned());
                }
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Persistent Profile Binding Metadata (`.cf4-browser-binding.json`)
// ---------------------------------------------------------------------------

/// Reads `<profile_dir>/.cf4-browser-binding.json`, refusing symlinks or path escapes.
fn read_profile_binding(browser_root: &Path, profile_dir: &Path) -> Result<Option<BrowserProfileBinding>, String> {
    verify_path_under_root(browser_root, profile_dir)?;
    let binding_path = profile_dir.join(BROWSER_BINDING_FILE);
    match std::fs::symlink_metadata(&binding_path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("failed to inspect browser profile binding metadata: {e}")),
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err("refusing to read symlinked browser profile binding metadata".to_owned());
        }
        Ok(meta) if !meta.is_file() => {
            return Err("browser profile binding path is not a regular file".to_owned());
        }
        Ok(_) => {}
    }
    let raw = std::fs::read_to_string(&binding_path)
        .map_err(|e| format!("failed to read browser profile binding metadata: {e}"))?;
    let binding: BrowserProfileBinding = serde_json::from_str(&raw).map_err(|_| {
        "Saved CF4 browser profile binding metadata is unreadable. Clear the saved CF4 browser profile and sign in again."
            .to_owned()
    })?;
    Ok(Some(binding))
}

/// Records that `profile_dir` belongs to Google Chrome from now on.
pub(crate) fn bind_profile_to_google_chrome(browser_root: &Path, profile_dir: &Path) -> Result<(), String> {
    if read_profile_binding(browser_root, profile_dir)?.is_some() {
        return Ok(());
    }
    let binding = BrowserProfileBinding { version: 1, product_label: GOOGLE_CHROME.to_owned() };
    let bytes = serde_json::to_vec_pretty(&binding)
        .map_err(|e| format!("failed to serialize browser profile binding metadata: {e}"))?;
    write_private_file_atomic(&profile_dir.join(BROWSER_BINDING_FILE), &bytes)
        .map_err(|e| format!("failed to persist browser profile binding metadata: {e}"))
}

/// Whether `profile_dir` has anything that CF4 did not put there itself. A folder that cannot be
/// read counts.
fn has_existing_profile_state(profile_dir: &Path) -> bool {
    let entries = match std::fs::read_dir(profile_dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return false,
        Err(_) => return true,
    };
    for entry in entries {
        let Ok(entry) = entry else {
            return true;
        };
        let name = entry.file_name();
        // The last two are left over from older versions of CF4.
        let is_cf4_marker = name.to_str().is_some_and(|s| {
            s == BROWSER_BINDING_FILE || s == ".cf4-handover-interrupted" || s.starts_with(".cf4-storage-probe-")
        });
        if !is_cf4_marker {
            return true;
        }
    }
    false
}

/// Checks that Google Chrome may open the saved profile in `profile_dir`, if there is one.
pub(crate) fn verify_profile_of_google_chrome(browser_root: &Path, profile_dir: &Path) -> Result<(), NoSignedInChrome> {
    let refused = |message: String| NoSignedInChrome { profile_of: None, message };
    match read_profile_binding(browser_root, profile_dir).map_err(refused)? {
        Some(binding) if binding.product_label == GOOGLE_CHROME => Ok(()),
        Some(BrowserProfileBinding { product_label, .. }) => Err(NoSignedInChrome {
            message: format!("The saved profile belongs to {product_label}. Clear it to use Google Chrome."),
            profile_of: Some(product_label),
        }),
        None if has_existing_profile_state(profile_dir) => Err(refused(MISSING_BINDING_METADATA_ERR.to_owned())),
        None => Ok(()),
    }
}

/// Builds a sanitized child environment stripped of personal Playwright extension tokens and CF4
/// member grants/board socket variables.
pub(crate) fn build_clean_child_env(
    env: &Env,
    temp_dir: Option<&Path>,
    display: Option<&str>,
) -> Vec<(OsString, OsString)> {
    const STRIPPED_KEYS: &[&str] = &[
        "PLAYWRIGHT_MCP_EXTENSION_TOKEN",
        "CF4_MEMBER",
        "CF4_GRANT",
        "CF4_SOCKET",
        "CF4_SOCK",
        "CF4_PROJECT",
        "CF4_TASK",
        "CF4_ROLE",
        "CF4_CHANNEL",
        "CF4_HOST",
    ];
    let mut pairs: Vec<(OsString, OsString)> = Vec::new();
    for (k, v) in env.iter() {
        let Some(k_str) = k.to_str() else { continue };
        if STRIPPED_KEYS.iter().any(|s| s.eq_ignore_ascii_case(k_str)) {
            continue;
        }
        if display.is_some() && (k_str == "DISPLAY" || k_str == "WAYLAND_DISPLAY") {
            continue;
        }
        if temp_dir.is_some() && (k_str == "TMPDIR" || k_str == "TEMP" || k_str == "TMP") {
            continue;
        }
        if k_str.eq_ignore_ascii_case("PATH") {
            continue;
        }
        pairs.push((k.to_os_string(), v.to_os_string()));
    }
    pairs.push((OsString::from("PATH"), crate::found::programs_path(env)));
    if let Some(tmp) = temp_dir {
        pairs.push((OsString::from("TMPDIR"), tmp.as_os_str().to_os_string()));
        pairs.push((OsString::from("TEMP"), tmp.as_os_str().to_os_string()));
        pairs.push((OsString::from("TMP"), tmp.as_os_str().to_os_string()));
    }
    if let Some(disp) = display {
        pairs.push((OsString::from("DISPLAY"), OsString::from(disp)));
    }
    pairs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chrome_major_parses_platform_outputs_and_rejects_unknown_versions() {
        assert_eq!(parse_chrome_major("159.0.8154.113\n"), Some(159));
        assert_eq!(parse_chrome_major("Google Chrome 144.0.7559.59\n"), Some(144));
        assert_eq!(windows_chrome_major("Status=Valid\r\nProductVersion=143.0.7499.41\r\n"), Some(143));
        assert_eq!(windows_chrome_major("ProductName=Google Chrome\r\n"), None);
        for value in ["", "unknown", "144.", "144.bad", "0.1", "Chrome for Testing 159.0.1.1"] {
            assert_eq!(parse_chrome_major(value), None, "{value}");
        }
    }

    /// Makes `path` pass for a verified browser until its file changes.
    fn pretend_verified(path: &Path, label: &'static str, chrome_major: Option<u32>) {
        std::fs::write(path, "original").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let info = VendorInfo { browser: VerifiedVendorBrowser { label }, chrome_major };
        vendor_signature_cache().insert(vendor_cache_key(path).unwrap(), Some(info));
    }

    #[test]
    fn signed_in_pages_need_google_chrome_144_or_newer() {
        use crate::browser::{BrowserEngine, PlaywrightEngineConfig, PlaywrightLibraryEngine};
        use cf_proto::PersistentBrowserKind::{Unavailable, VendorSigned};

        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("chrome");
        let engine = PlaywrightLibraryEngine::with_config(PlaywrightEngineConfig {
            vendor_browser_override: Some(path.clone()),
            browser_root_override: Some(tmp.path().join("browser")),
            ..PlaywrightEngineConfig::default()
        });
        let shown = || {
            let status = engine.runtime_status_in_env(&Env::from_pairs([("PATH", "")]), false);
            (status.persistent_browser_kind, status.persistent_browser_label, status.persistent_browser_notice.unwrap())
        };
        assert_eq!(shown(), (Unavailable, None, INSTALL_CHROME.to_owned()));

        pretend_verified(&path, "Google Chrome", Some(159));
        assert_eq!(
            shown(),
            (VendorSigned, Some("Google Chrome".to_owned()), format!("Version 159. {VENDOR_SIGNED_NOTICE}"))
        );
        for too_old in [Some(143), None] {
            pretend_verified(&path, "Google Chrome", too_old);
            assert_eq!(shown(), (Unavailable, None, UPDATE_CHROME.to_owned()), "{too_old:?}");
        }
        pretend_verified(&path, "Google Chrome", Some(144));
        assert_eq!(shown().0, VendorSigned);
        pretend_verified(&path, "Microsoft Edge", None);
        assert_eq!(shown(), (Unavailable, None, INSTALL_CHROME.to_owned()));

        // The cache forgets a program that was replaced.
        pretend_verified(&path, "Google Chrome", Some(159));
        std::fs::write(&path, "unsigned replacement").unwrap();
        assert_eq!(shown(), (Unavailable, None, INSTALL_CHROME.to_owned()));
    }

    #[test]
    fn only_confirmed_answers_are_remembered() {
        let cache = CheckCache::default();
        let looks = std::cell::Cell::new(0);
        let look = |path: &str, answer: Checked<Option<u32>>| {
            cache.get_or_check(path.to_owned(), |_| {
                looks.set(looks.get() + 1);
                answer
            })
        };
        assert_eq!(look("chrome", Checked::Transient(None)), None);
        assert_eq!(look("chrome", Checked::Transient(Some(0))), Some(0), "looked again");
        assert_eq!(look("chrome", Checked::Confirmed(Some(159))), Some(159), "looked again");
        assert_eq!(look("chrome", Checked::Transient(None)), Some(159));
        assert_eq!(look("not-chrome", Checked::Confirmed(None)), None);
        assert_eq!(look("not-chrome", Checked::Confirmed(Some(159))), None);
        assert_eq!(looks.get(), 4);
    }

    #[cfg(unix)]
    #[test]
    fn a_program_that_is_not_heard_to_its_end_says_nothing_for_good() {
        use std::os::unix::fs::PermissionsExt as _;

        let tmp = tempfile::tempdir().unwrap();
        let program = |name: &str, does: &str| {
            let path = tmp.path().join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{does}\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            path
        };
        let limit = Duration::from_secs(10);
        for (path, limit) in [
            (program("slow", "exec sleep 30"), Duration::from_millis(100)),
            (program("still-printing", "(sleep 2; echo v22.4.1) & exit 0"), Duration::from_millis(300)),
            (program("killed", "kill -9 $$"), limit),
            (tmp.path().join("missing"), limit),
        ] {
            let started = cf_process::Program::new(&path);
            assert_eq!(chrome_major_printed_by(&started, limit), Checked::Transient(None), "{path:?}");
            let version = node_version_printed_by(&path, limit);
            assert_eq!(version, Checked::Transient(NodeVersionCheck::Invalid), "{path:?}");
            #[cfg(target_os = "macos")]
            assert_eq!(run_program_capture_within(&started, limit), None, "{path:?}");
        }

        let broken = program("broken", "exit 1");
        assert_eq!(chrome_major_printed_by(&cf_process::Program::new(&broken), limit), Checked::Confirmed(None));
        assert_eq!(node_version_printed_by(&broken, limit), Checked::Confirmed(NodeVersionCheck::Invalid));
        let chrome = program("chrome", "echo Google Chrome 159.0.0.0");
        assert_eq!(chrome_major_printed_by(&cf_process::Program::new(&chrome), limit), Checked::Confirmed(Some(159)));
        let node = program("node", "echo v22.4.1");
        let supported = NodeVersionCheck::Supported { raw: "v22.4.1".to_owned() };
        assert_eq!(node_version_printed_by(&node, limit), Checked::Confirmed(supported));
    }

    #[test]
    fn a_saved_profile_stays_with_the_browser_it_belongs_to() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let profile = root.join("host-profile");
        let binding = profile.join(BROWSER_BINDING_FILE);
        std::fs::create_dir(&profile).unwrap();
        let check = || verify_profile_of_google_chrome(&root, &profile);

        assert_eq!(check(), Ok(()), "a new profile belongs to nobody yet");
        std::fs::write(profile.join(".cf4-handover-interrupted"), "").unwrap();
        std::fs::write(profile.join(".cf4-storage-probe-1"), "").unwrap();
        assert_eq!(check(), Ok(()), "leftovers of an older CF4 are not a person's data");

        bind_profile_to_google_chrome(&root, &profile).unwrap();
        std::fs::write(profile.join("Local State"), "{}").unwrap();
        assert_eq!(check(), Ok(()));

        for (kind, label) in [("cftTrustedOnly", "Chrome for Testing"), ("vendorSigned", "Microsoft Edge")] {
            let old = serde_json::json!({
                "version": 1, "kind": kind, "executablePath": "/gone", "productLabel": label,
            });
            std::fs::write(&binding, old.to_string()).unwrap();
            let refused = check().unwrap_err();
            assert_eq!(refused.profile_of.as_deref(), Some(label));
            assert_eq!(
                refused.message,
                format!("The saved profile belongs to {label}. Clear it to use Google Chrome.")
            );
        }

        std::fs::remove_file(&binding).unwrap();
        assert!(check().unwrap_err().message.contains("missing its browser binding"));
        std::fs::write(&binding, "not json").unwrap();
        assert!(check().unwrap_err().message.contains("unreadable"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn chrome_version_comes_from_the_app_plist() {
        let tmp = tempfile::tempdir().unwrap();
        let contents = tmp.path().join("Google Chrome.app/Contents");
        std::fs::create_dir_all(contents.join("MacOS")).unwrap();
        let exe = contents.join("MacOS/Google Chrome");
        assert_eq!(read_chrome_major(&exe), Checked::Confirmed(None));
        std::fs::write(
            contents.join("Info.plist"),
            r#"<plist version="1.0"><dict><key>CFBundleShortVersionString</key><string>159.0.0.0</string></dict></plist>"#,
        ).unwrap();
        assert_eq!(read_chrome_major(&exe), Checked::Confirmed(Some(159)));
    }
}
