//! How the window was installed (`UPD-09`), and so whether it looks for an update and may
//! install one itself.
//!
//! The decision is [`classify_install`], a pure function of an [`InstallProbe`]: every kind is
//! tested on any system. [`detect_install_kind`] fills the probe from the running program
//! (its path, its bundle, its folder's markers, the Store package identity) and classifies it.

use std::path::{Component, Path, PathBuf};

use cf_base::env::Env;
use serde::Serialize;

/// The bundle ID of a release candidate (`scripts/package-candidate.sh`). A candidate never
/// updates itself: it is replaced by the next candidate.
pub const CANDIDATE_BUNDLE_ID: &str = "dev.ngvoicu.consensflow4.candidate";
/// Names the update feed of a test (Phase 6's `test-updater-*.sh`). A `test-door` build
/// classifies its install only while it is set. No other build reads it (`UPD-12`).
#[cfg(any(test, feature = "test-door"))]
pub const TEST_UPDATER_URL_VAR: &str = "CF4_TEST_UPDATER_URL";
/// The self-extracting `portable.exe` that started the window, when its launcher says so.
pub const PORTABLE_EXE_VAR: &str = "CF4_PORTABLE_EXE";

/// What the NSIS installer writes beside `cf-desktop.exe` (`scripts/windows-installer.nsi`).
#[cfg_attr(not(windows), allow(dead_code, reason = "read by the Windows probe; named here so tests run everywhere"))]
const UNINSTALLER: &str = "Uninstall.exe";
/// What `portable.exe` writes once it has extracted the window (`scripts/windows-portable.nsi`).
#[cfg_attr(not(windows), allow(dead_code, reason = "read by the Windows probe; named here so tests run everywhere"))]
const UNPACKED_SENTINEL: &str = ".unpacked";
/// Beside `cf-desktop.exe` in every Windows release: installed, `portable.exe` and `portable.zip`.
#[cfg_attr(not(windows), allow(dead_code, reason = "read by the Windows probe; named here so tests run everywhere"))]
const RELEASE_INFO: &str = "RELEASE-INFO.json";

/// `GetCurrentPackageFullName`'s answers (`winerror.h`), named here so that their meaning is
/// tested on every system.
#[cfg_attr(not(windows), allow(dead_code, reason = "read by the Windows probe; named here so tests run everywhere"))]
const ERROR_SUCCESS: u32 = 0;
#[cfg_attr(not(windows), allow(dead_code, reason = "read by the Windows probe; named here so tests run everywhere"))]
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
#[cfg_attr(not(windows), allow(dead_code, reason = "read by the Windows probe; named here so tests run everywhere"))]
const APPMODEL_ERROR_NO_PACKAGE: u32 = 15700;

/// How the running window was installed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum InstallKind {
    /// A Mac `.app` the window may replace in place.
    MacAppWritable { bundle_path: PathBuf },
    /// A Mac `.app` that cannot be replaced: translocated, on a read-only disk (a mounted DMG),
    /// in a folder the person cannot write, or reached through a symbolic link.
    MacAppReadOnlyOrTranslocated { bundle_path: Option<PathBuf>, reason: String },
    /// A Microsoft Store (MSIX) package: the Store updates it.
    WinMsixStore { package_full_name: Option<String> },
    /// Installed by the NSIS installer.
    WinNsisInstalled { install_dir: PathBuf },
    /// Extracted by the self-extracting `portable.exe`.
    WinPortableExe { extract_dir: PathBuf, launcher_exe: Option<PathBuf> },
    /// Unpacked from `portable.zip`.
    WinPortableZip { app_dir: PathBuf },
    /// A debug build, a release candidate, a test build, or a program run from where no
    /// release puts it.
    DevOrCandidate { reason: String },
}

impl InstallKind {
    /// Whether the window looks for an update at all. The Store updates its own packages, and a
    /// development build or candidate is not updated from the release feed.
    pub fn polling_enabled(&self) -> bool {
        !matches!(self, Self::WinMsixStore { .. } | Self::DevOrCandidate { .. })
    }

    /// Whether the window may install an update itself, rather than only say one is out.
    pub fn in_app_install_supported(&self) -> bool {
        matches!(self, Self::MacAppWritable { .. } | Self::WinNsisInstalled { .. })
    }

    #[allow(dead_code, reason = "for the Store-managed paths of UPD-17 and after")]
    pub fn is_msix_store(&self) -> bool {
        matches!(self, Self::WinMsixStore { .. })
    }

    /// The release feed's name for this machine's build (`darwin-arm64`, `windows-x64`, ...).
    pub fn target_name(&self) -> Option<&'static str> {
        cf_host::release::target_name_for(std::env::consts::OS, std::env::consts::ARCH)
    }
}

/// The system an [`InstallProbe`] describes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeSystem {
    Mac,
    Windows,
    Other,
}

/// What [`classify_install`] decides from: the build's own flags and what was found on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallProbe {
    pub system: ProbeSystem,
    /// `cfg!(debug_assertions)`.
    pub debug_build: bool,
    /// `cfg!(feature = "test-door")`.
    pub test_door_build: bool,
    /// `cfg!(feature = "store-build")`.
    pub store_build: bool,
    /// `CF4_TEST_UPDATER_URL` is set and not empty; read in `test-door` builds only.
    pub test_updater_url_set: bool,
    /// The running program, as the system names it.
    pub current_exe: Option<PathBuf>,
    pub mac: MacFacts,
    pub windows: WindowsFacts,
}

/// What was found about the `.app` the program runs from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MacFacts {
    /// `CFBundleIdentifier` from `Contents/Info.plist`.
    pub bundle_identifier: Option<String>,
    /// The folder holding the `.app` is on a read-only mount (`MNT_RDONLY`).
    pub read_only_mount: bool,
    /// The folder holding the `.app` may be written (`access(W_OK)`).
    pub parent_writable: bool,
    /// The `.app` itself may be written.
    pub bundle_writable: bool,
    /// The `.app` is a symbolic link: an atomic swap refuses to replace one.
    pub bundle_is_symlink: bool,
}

/// Whether the process has an MSIX package identity.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum PackageIdentity {
    #[default]
    Unpackaged,
    #[cfg_attr(
        not(windows),
        allow(dead_code, reason = "read by the Windows probe; named here so tests run everywhere")
    )]
    Packaged { full_name: Option<String> },
}

/// What was found beside `cf-desktop.exe` and in the registry.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WindowsFacts {
    pub package: PackageIdentity,
    /// `Uninstall.exe` is beside the program.
    pub uninstaller_beside_exe: bool,
    /// `HKCU\Software\ConsensFlow4\InstallDir`.
    pub registry_install_dir: Option<PathBuf>,
    /// `.unpacked` is beside the program.
    pub unpacked_sentinel_beside_exe: bool,
    /// `RELEASE-INFO.json` is beside the program.
    pub release_info_beside_exe: bool,
    /// [`PORTABLE_EXE_VAR`].
    pub portable_launcher_exe: Option<PathBuf>,
}

/// How the install a probe describes is to be treated.
pub fn classify_install(probe: &InstallProbe) -> InstallKind {
    if probe.debug_build {
        return dev("a debug build");
    }
    if probe.test_door_build && !probe.test_updater_url_set {
        return dev("a test-door build without CF4_TEST_UPDATER_URL");
    }
    if probe.mac.bundle_identifier.as_deref() == Some(CANDIDATE_BUNDLE_ID) {
        return dev("a release candidate");
    }
    match probe.system {
        ProbeSystem::Mac => classify_mac(probe),
        ProbeSystem::Windows => classify_windows(probe),
        ProbeSystem::Other => dev("no in-app updates on this system"),
    }
}

fn dev(reason: &str) -> InstallKind {
    InstallKind::DevOrCandidate { reason: reason.to_owned() }
}

fn read_only(bundle_path: PathBuf, reason: &str) -> InstallKind {
    InstallKind::MacAppReadOnlyOrTranslocated { bundle_path: Some(bundle_path), reason: reason.to_owned() }
}

fn classify_mac(probe: &InstallProbe) -> InstallKind {
    let Some(exe) = probe.current_exe.as_deref() else {
        return dev("the program's own path is unknown");
    };
    let Some(bundle) = mac_bundle_of(exe) else {
        return dev("not run from inside a .app bundle");
    };
    let facts = &probe.mac;
    if is_translocated(&bundle) {
        return read_only(bundle, "macOS runs the app from App Translocation: move it to Applications");
    }
    if facts.read_only_mount {
        let reason = if bundle.starts_with("/Volumes") {
            "the app runs from a disk image: copy it to Applications"
        } else {
            "the app is on a read-only volume"
        };
        return read_only(bundle, reason);
    }
    if facts.bundle_is_symlink {
        return read_only(bundle, "the app is reached through a symbolic link");
    }
    if !facts.parent_writable {
        return read_only(bundle, "the folder holding the app cannot be written");
    }
    if !facts.bundle_writable {
        return read_only(bundle, "the app cannot be written");
    }
    InstallKind::MacAppWritable { bundle_path: bundle }
}

fn classify_windows(probe: &InstallProbe) -> InstallKind {
    let facts = &probe.windows;
    if let PackageIdentity::Packaged { full_name } = &facts.package {
        return InstallKind::WinMsixStore { package_full_name: full_name.clone() };
    }
    if probe.store_build {
        return InstallKind::WinMsixStore { package_full_name: None };
    }
    let Some(exe_dir) = probe.current_exe.as_deref().and_then(windows_parent) else {
        return dev("the program's own folder is unknown");
    };
    let registered =
        facts.registry_install_dir.as_deref().is_some_and(|install_dir| same_windows_folder(install_dir, &exe_dir));
    if facts.uninstaller_beside_exe || registered {
        return InstallKind::WinNsisInstalled { install_dir: exe_dir };
    }
    if facts.unpacked_sentinel_beside_exe {
        return InstallKind::WinPortableExe { extract_dir: exe_dir, launcher_exe: facts.portable_launcher_exe.clone() };
    }
    if facts.release_info_beside_exe {
        return InstallKind::WinPortableZip { app_dir: exe_dir };
    }
    dev("no installer, portable or Store release beside the program")
}

/// The folder holding a Windows program. Off Windows `Path::parent` does not split at `\`, so
/// the classification of a Windows probe is the same on every system.
fn windows_parent(exe: &Path) -> Option<PathBuf> {
    if cfg!(windows) {
        return exe.parent().filter(|dir| !dir.as_os_str().is_empty()).map(Path::to_path_buf);
    }
    let text = exe.to_str()?;
    let dir = &text[..text.rfind(['\\', '/'])?];
    (!dir.is_empty()).then(|| PathBuf::from(dir))
}

/// The `.app` holding a program at `<name>.app/Contents/MacOS/<program>`.
pub fn mac_bundle_of(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let bundle = contents.parent()?;
    let is_app = bundle.extension().is_some_and(|ext| ext == "app") && bundle.file_name().is_some();
    (macos.file_name()? == "MacOS" && contents.file_name()? == "Contents" && is_app).then(|| bundle.to_path_buf())
}

/// Whether macOS runs the bundle from App Translocation's randomized read-only copy.
pub fn is_translocated(bundle: &Path) -> bool {
    bundle.components().any(|part| matches!(part, Component::Normal(name) if name == "AppTranslocation"))
}

/// `CFBundleIdentifier` of an XML `Info.plist`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code, reason = "macOS only; tested on every system"))]
pub fn bundle_identifier_from_plist(plist: &str) -> Option<String> {
    let after_key = &plist[plist.find("<key>CFBundleIdentifier</key>")? + "<key>CFBundleIdentifier</key>".len()..];
    let value = after_key.trim_start().strip_prefix("<string>")?;
    let identifier = value[..value.find("</string>")?].trim();
    (!identifier.is_empty()).then(|| identifier.to_owned())
}

/// What `GetCurrentPackageFullName`'s status says of the process. A buffer too small for the
/// name still means a package identity.
#[cfg_attr(not(windows), allow(dead_code, reason = "read by the Windows probe; named here so tests run everywhere"))]
pub fn package_identity_from_status(status: u32, full_name: Option<String>) -> PackageIdentity {
    match status {
        ERROR_SUCCESS => PackageIdentity::Packaged { full_name: full_name.filter(|name| !name.is_empty()) },
        ERROR_INSUFFICIENT_BUFFER => PackageIdentity::Packaged { full_name: None },
        APPMODEL_ERROR_NO_PACKAGE => PackageIdentity::Unpackaged,
        _ => PackageIdentity::Unpackaged,
    }
}

/// Whether two Windows folders are the same, however their letters, separators, verbatim
/// prefix and trailing separators are written.
pub fn same_windows_folder(a: &Path, b: &Path) -> bool {
    let (a, b) = (normalize_windows_folder(a), normalize_windows_folder(b));
    !a.is_empty() && a == b
}

fn normalize_windows_folder(path: &Path) -> String {
    let text = path.to_string_lossy().replace('/', "\\");
    let text = match text.strip_prefix(r"\\?\UNC\") {
        Some(rest) => format!(r"\\{rest}"),
        None => text.strip_prefix(r"\\?\").map(str::to_owned).unwrap_or(text),
    };
    text.trim_end_matches('\\').to_lowercase()
}

/// How the running window was installed.
pub fn detect_install_kind(env: &Env) -> InstallKind {
    classify_install(&probe_install(env))
}

/// The probe of the running window.
pub fn probe_install(env: &Env) -> InstallProbe {
    let current_exe = std::env::current_exe().ok();
    let system = if cfg!(target_os = "macos") {
        ProbeSystem::Mac
    } else if cfg!(windows) {
        ProbeSystem::Windows
    } else {
        ProbeSystem::Other
    };
    #[cfg(target_os = "macos")]
    let mac = current_exe.as_deref().and_then(mac_bundle_of).map(|bundle| mac_facts(&bundle)).unwrap_or_default();
    #[cfg(not(target_os = "macos"))]
    let mac = MacFacts::default();
    #[cfg(windows)]
    let windows = windows_facts(current_exe.as_deref(), env);
    #[cfg(not(windows))]
    let windows = WindowsFacts { portable_launcher_exe: env.path(PORTABLE_EXE_VAR), ..WindowsFacts::default() };
    #[cfg(feature = "test-door")]
    let test_updater_url_set = env.text(TEST_UPDATER_URL_VAR).is_some();
    #[cfg(not(feature = "test-door"))]
    let test_updater_url_set = false;
    InstallProbe {
        system,
        debug_build: cfg!(debug_assertions),
        test_door_build: cfg!(feature = "test-door"),
        store_build: cfg!(feature = "store-build"),
        test_updater_url_set,
        current_exe,
        mac,
        windows,
    }
}

/// What the disk says of a `.app`.
#[cfg(target_os = "macos")]
fn mac_facts(bundle: &Path) -> MacFacts {
    let parent = bundle.parent().unwrap_or(bundle);
    MacFacts {
        bundle_identifier: std::fs::read_to_string(bundle.join("Contents").join("Info.plist"))
            .ok()
            .as_deref()
            .and_then(bundle_identifier_from_plist),
        read_only_mount: unix::mount_is_read_only(parent),
        parent_writable: unix::writable(parent),
        bundle_writable: unix::writable(bundle),
        bundle_is_symlink: std::fs::symlink_metadata(bundle).is_ok_and(|meta| meta.file_type().is_symlink()),
    }
}

#[cfg(target_os = "macos")]
mod unix {
    use std::ffi::CString;
    use std::mem::MaybeUninit;
    use std::os::unix::ffi::OsStrExt as _;
    use std::path::Path;

    fn c_path(path: &Path) -> Option<CString> {
        CString::new(path.as_os_str().as_bytes()).ok()
    }

    /// Whether this process may write `path`.
    pub(super) fn writable(path: &Path) -> bool {
        let Some(path) = c_path(path) else { return false };
        // SAFETY: `path` is a NUL-terminated string that outlives the call.
        unsafe { libc::access(path.as_ptr(), libc::W_OK) == 0 }
    }

    /// Whether `path` is on a read-only mount. Unknown counts as writable: the write checks
    /// still stand.
    pub(super) fn mount_is_read_only(path: &Path) -> bool {
        let Some(path) = c_path(path) else { return false };
        let mut stat = MaybeUninit::<libc::statfs>::zeroed();
        // SAFETY: `path` is NUL-terminated and `stat` is a writable `statfs` the call fills.
        if unsafe { libc::statfs(path.as_ptr(), stat.as_mut_ptr()) } != 0 {
            return false;
        }
        // SAFETY: `statfs` returned 0, so it filled `stat` (which started zeroed anyway).
        let stat = unsafe { stat.assume_init() };
        stat.f_flags & (libc::MNT_RDONLY as u32) != 0
    }
}

/// What is beside the program, and what Windows says of the process.
#[cfg(windows)]
fn windows_facts(exe: Option<&Path>, env: &Env) -> WindowsFacts {
    let beside = |name: &str| exe.and_then(Path::parent).is_some_and(|dir| dir.join(name).is_file());
    WindowsFacts {
        package: win::current_package(),
        uninstaller_beside_exe: beside(UNINSTALLER),
        registry_install_dir: win::registry_install_dir(),
        unpacked_sentinel_beside_exe: beside(UNPACKED_SENTINEL),
        release_info_beside_exe: beside(RELEASE_INFO),
        portable_launcher_exe: env.path(PORTABLE_EXE_VAR),
    }
}

#[cfg(windows)]
mod win {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt as _;
    use std::path::PathBuf;

    use windows_sys::Win32::Storage::Packaging::Appx::GetCurrentPackageFullName;
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};

    use super::{package_identity_from_status, PackageIdentity};

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(Some(0)).collect()
    }

    fn until_nul(units: &[u16]) -> &[u16] {
        units.iter().position(|&unit| unit == 0).map_or(units, |end| &units[..end])
    }

    pub(super) fn current_package() -> PackageIdentity {
        let mut buffer = [0u16; 256];
        let mut length = buffer.len() as u32;
        // SAFETY: `length` is `buffer`'s length in UTF-16 units; the call writes at most that many.
        let status = unsafe { GetCurrentPackageFullName(&mut length, buffer.as_mut_ptr()) };
        let written = &buffer[..(length as usize).min(buffer.len())];
        package_identity_from_status(status, Some(String::from_utf16_lossy(until_nul(written))))
    }

    pub(super) fn registry_install_dir() -> Option<PathBuf> {
        let key = wide(r"Software\ConsensFlow4");
        let value = wide("InstallDir");
        let mut buffer = vec![0u16; 1024];
        let mut bytes = (buffer.len() * 2) as u32;
        // SAFETY: `key` and `value` are NUL-terminated; `bytes` is `buffer`'s size in bytes and
        // the call writes at most that many into it.
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                value.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buffer.as_mut_ptr().cast(),
                &mut bytes,
            )
        };
        if status != 0 {
            return None;
        }
        let units = until_nul(&buffer[..(bytes as usize / 2).min(buffer.len())]);
        (!units.is_empty()).then(|| PathBuf::from(OsString::from_wide(units)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const APP_EXE: &str = "/Applications/ConsensFlow 4.app/Contents/MacOS/cf-desktop";
    const WIN_EXE: &str = r"C:\Users\me\AppData\Local\Programs\ConsensFlow 4\cf-desktop.exe";
    const WIN_DIR: &str = r"C:\Users\me\AppData\Local\Programs\ConsensFlow 4";

    fn writable_mac() -> MacFacts {
        MacFacts {
            bundle_identifier: Some("dev.ngvoicu.consensflow4".to_owned()),
            read_only_mount: false,
            parent_writable: true,
            bundle_writable: true,
            bundle_is_symlink: false,
        }
    }

    fn mac(exe: &str, facts: MacFacts) -> InstallProbe {
        InstallProbe {
            system: ProbeSystem::Mac,
            debug_build: false,
            test_door_build: false,
            store_build: false,
            test_updater_url_set: false,
            current_exe: Some(PathBuf::from(exe)),
            mac: facts,
            windows: WindowsFacts::default(),
        }
    }

    fn windows(exe: &str, facts: WindowsFacts) -> InstallProbe {
        InstallProbe {
            system: ProbeSystem::Windows,
            mac: MacFacts::default(),
            windows: facts,
            ..mac(exe, MacFacts::default())
        }
    }

    fn is_dev(kind: &InstallKind) -> bool {
        matches!(kind, InstallKind::DevOrCandidate { .. })
    }

    fn mac_read_only_reason(kind: InstallKind) -> String {
        match kind {
            InstallKind::MacAppReadOnlyOrTranslocated { bundle_path: Some(_), reason } => reason,
            other => panic!("expected a read-only Mac app, got {other:?}"),
        }
    }

    #[test]
    fn a_writable_mac_app_is_installed_in_place() {
        assert_eq!(
            classify_install(&mac(APP_EXE, writable_mac())),
            InstallKind::MacAppWritable { bundle_path: PathBuf::from("/Applications/ConsensFlow 4.app") }
        );
    }

    #[test]
    fn a_translocated_mac_app_is_read_only() {
        let exe =
            "/private/var/folders/xy/abc/T/AppTranslocation/1234-ABCD/d/ConsensFlow 4.app/Contents/MacOS/cf-desktop";
        assert!(mac_read_only_reason(classify_install(&mac(exe, writable_mac()))).contains("Translocation"));
        let exe = "/var/folders/xy/AppTranslocation/1/d/ConsensFlow 4.app/Contents/MacOS/cf-desktop";
        assert!(mac_read_only_reason(classify_install(&mac(exe, writable_mac()))).contains("Translocation"));
    }

    #[test]
    fn a_mac_app_on_a_read_only_mount_is_read_only() {
        let facts = MacFacts { read_only_mount: true, ..writable_mac() };
        let dmg = "/Volumes/ConsensFlow 4/ConsensFlow 4.app/Contents/MacOS/cf-desktop";
        assert!(mac_read_only_reason(classify_install(&mac(dmg, facts.clone()))).contains("disk image"));
        assert!(mac_read_only_reason(classify_install(&mac(APP_EXE, facts))).contains("read-only volume"));
    }

    #[test]
    fn a_mac_app_in_a_folder_that_cannot_be_written_is_read_only() {
        let facts = MacFacts { parent_writable: false, ..writable_mac() };
        assert!(mac_read_only_reason(classify_install(&mac(APP_EXE, facts))).contains("folder"));
        let facts = MacFacts { bundle_writable: false, ..writable_mac() };
        assert!(mac_read_only_reason(classify_install(&mac(APP_EXE, facts))).contains("cannot be written"));
    }

    #[test]
    fn a_symlinked_mac_app_is_read_only() {
        let facts = MacFacts { bundle_is_symlink: true, ..writable_mac() };
        assert!(mac_read_only_reason(classify_install(&mac(APP_EXE, facts))).contains("symbolic link"));
    }

    #[test]
    fn a_mac_program_outside_a_bundle_is_dev() {
        assert!(is_dev(&classify_install(&mac("/Users/me/consensflow-4/target/release/cf-desktop", writable_mac()))));
        let no_exe = InstallProbe { current_exe: None, ..mac(APP_EXE, writable_mac()) };
        assert!(is_dev(&classify_install(&no_exe)));
    }

    #[test]
    fn a_candidate_bundle_is_dev_or_candidate() {
        let facts = MacFacts { bundle_identifier: Some(CANDIDATE_BUNDLE_ID.to_owned()), ..writable_mac() };
        assert_eq!(
            classify_install(&mac("/Applications/ConsensFlow4 Candidate.app/Contents/MacOS/cf-desktop", facts)),
            InstallKind::DevOrCandidate { reason: "a release candidate".to_owned() }
        );
    }

    #[test]
    fn a_debug_build_is_dev_whatever_its_install() {
        let probe = InstallProbe { debug_build: true, test_updater_url_set: true, ..mac(APP_EXE, writable_mac()) };
        assert!(is_dev(&classify_install(&probe)));
        let probe = InstallProbe { debug_build: true, ..windows(WIN_EXE, nsis_by_uninstaller()) };
        assert!(is_dev(&classify_install(&probe)));
    }

    #[test]
    fn a_test_door_build_classifies_only_with_a_test_updater_url() {
        let without = InstallProbe { test_door_build: true, ..mac(APP_EXE, writable_mac()) };
        assert!(is_dev(&classify_install(&without)));
        let with = InstallProbe { test_updater_url_set: true, ..without.clone() };
        assert!(matches!(classify_install(&with), InstallKind::MacAppWritable { .. }));

        let without = InstallProbe { test_door_build: true, ..windows(WIN_EXE, nsis_by_uninstaller()) };
        assert!(is_dev(&classify_install(&without)));
        let with = InstallProbe { test_updater_url_set: true, ..without };
        assert!(matches!(classify_install(&with), InstallKind::WinNsisInstalled { .. }));
    }

    #[test]
    fn other_systems_are_dev() {
        let probe = InstallProbe { system: ProbeSystem::Other, ..mac("/usr/bin/cf-desktop", MacFacts::default()) };
        assert!(is_dev(&classify_install(&probe)));
    }

    fn nsis_by_uninstaller() -> WindowsFacts {
        WindowsFacts { uninstaller_beside_exe: true, release_info_beside_exe: true, ..WindowsFacts::default() }
    }

    #[test]
    fn an_msix_package_wins_over_every_other_marker() {
        let facts = WindowsFacts {
            package: PackageIdentity::Packaged { full_name: Some("ConsensFlow4_4.0.0.0_x64__abc".to_owned()) },
            unpacked_sentinel_beside_exe: true,
            ..nsis_by_uninstaller()
        };
        assert_eq!(
            classify_install(&windows(WIN_EXE, facts)),
            InstallKind::WinMsixStore { package_full_name: Some("ConsensFlow4_4.0.0.0_x64__abc".to_owned()) }
        );
    }

    #[test]
    fn a_store_build_is_msix_without_a_package_identity() {
        let probe = InstallProbe { store_build: true, ..windows(WIN_EXE, nsis_by_uninstaller()) };
        assert_eq!(classify_install(&probe), InstallKind::WinMsixStore { package_full_name: None });
    }

    #[test]
    fn package_status_success_and_short_buffer_both_mean_a_package() {
        assert_eq!(
            package_identity_from_status(0, Some("Pkg_1.0_x64__h".to_owned())),
            PackageIdentity::Packaged { full_name: Some("Pkg_1.0_x64__h".to_owned()) }
        );
        assert_eq!(package_identity_from_status(0, Some(String::new())), PackageIdentity::Packaged { full_name: None });
        assert_eq!(package_identity_from_status(122, None), PackageIdentity::Packaged { full_name: None });
        assert_eq!(package_identity_from_status(15700, None), PackageIdentity::Unpackaged);
        assert_eq!(package_identity_from_status(87, None), PackageIdentity::Unpackaged);
    }

    #[test]
    fn nsis_is_found_by_its_uninstaller() {
        assert_eq!(
            classify_install(&windows(WIN_EXE, nsis_by_uninstaller())),
            InstallKind::WinNsisInstalled { install_dir: PathBuf::from(WIN_DIR) }
        );
    }

    #[test]
    fn nsis_is_found_by_its_registry_install_dir_however_written() {
        for registered in [
            r"c:\users\ME\appdata\local\programs\consensflow 4\",
            r"C:\Users\me\AppData\Local\Programs\ConsensFlow 4\\",
            r"\\?\C:\Users\me\AppData\Local\Programs\ConsensFlow 4",
            "C:/Users/me/AppData/Local/Programs/ConsensFlow 4/",
        ] {
            let facts = WindowsFacts {
                registry_install_dir: Some(PathBuf::from(registered)),
                release_info_beside_exe: true,
                ..WindowsFacts::default()
            };
            assert_eq!(
                classify_install(&windows(WIN_EXE, facts)),
                InstallKind::WinNsisInstalled { install_dir: PathBuf::from(WIN_DIR) },
                "{registered}"
            );
        }
    }

    #[test]
    fn a_registry_install_dir_elsewhere_is_not_this_install() {
        let facts = WindowsFacts {
            registry_install_dir: Some(PathBuf::from(r"C:\Program Files\ConsensFlow 4")),
            release_info_beside_exe: true,
            ..WindowsFacts::default()
        };
        assert!(matches!(classify_install(&windows(WIN_EXE, facts)), InstallKind::WinPortableZip { .. }));
        assert!(!same_windows_folder(Path::new(""), Path::new(r"\")));
    }

    #[test]
    fn a_portable_exe_is_found_by_its_sentinel_with_its_launcher() {
        let exe = r"C:\Users\me\AppData\Local\ConsensFlow4\portable\4.0.0-abc\cf-desktop.exe";
        let facts = WindowsFacts {
            unpacked_sentinel_beside_exe: true,
            release_info_beside_exe: true,
            portable_launcher_exe: Some(PathBuf::from(r"D:\Downloads\ConsensFlow4-portable.exe")),
            ..WindowsFacts::default()
        };
        assert_eq!(
            classify_install(&windows(exe, facts.clone())),
            InstallKind::WinPortableExe {
                extract_dir: PathBuf::from(r"C:\Users\me\AppData\Local\ConsensFlow4\portable\4.0.0-abc"),
                launcher_exe: Some(PathBuf::from(r"D:\Downloads\ConsensFlow4-portable.exe")),
            }
        );
        let facts = WindowsFacts { portable_launcher_exe: None, ..facts };
        assert!(matches!(
            classify_install(&windows(exe, facts)),
            InstallKind::WinPortableExe { launcher_exe: None, .. }
        ));
    }

    #[test]
    fn a_portable_zip_is_found_by_its_release_info_alone() {
        let exe = r"D:\Tools\ConsensFlow4\cf-desktop.exe";
        let facts = WindowsFacts { release_info_beside_exe: true, ..WindowsFacts::default() };
        assert_eq!(
            classify_install(&windows(exe, facts)),
            InstallKind::WinPortableZip { app_dir: PathBuf::from(r"D:\Tools\ConsensFlow4") }
        );
    }

    #[test]
    fn a_windows_program_without_markers_is_dev() {
        assert!(is_dev(&classify_install(&windows(r"D:\src\target\release\cf-desktop.exe", WindowsFacts::default()))));
    }

    #[test]
    fn only_store_and_dev_do_not_poll() {
        let kinds = [
            (InstallKind::MacAppWritable { bundle_path: PathBuf::from("/A.app") }, true, true, false),
            (
                InstallKind::MacAppReadOnlyOrTranslocated { bundle_path: None, reason: String::new() },
                true,
                false,
                false,
            ),
            (InstallKind::WinMsixStore { package_full_name: None }, false, false, true),
            (InstallKind::WinNsisInstalled { install_dir: PathBuf::from(WIN_DIR) }, true, true, false),
            (
                InstallKind::WinPortableExe { extract_dir: PathBuf::from(WIN_DIR), launcher_exe: None },
                true,
                false,
                false,
            ),
            (InstallKind::WinPortableZip { app_dir: PathBuf::from(WIN_DIR) }, true, false, false),
            (InstallKind::DevOrCandidate { reason: String::new() }, false, false, false),
        ];
        for (kind, polls, installs, store) in kinds {
            assert_eq!(kind.polling_enabled(), polls, "{kind:?}");
            assert_eq!(kind.in_app_install_supported(), installs, "{kind:?}");
            assert_eq!(kind.is_msix_store(), store, "{kind:?}");
            assert_eq!(
                kind.target_name(),
                cf_host::release::target_name_for(std::env::consts::OS, std::env::consts::ARCH)
            );
        }
    }

    #[test]
    fn kinds_serialize_tagged_in_camel_case() {
        let json =
            serde_json::to_value(InstallKind::WinPortableExe { extract_dir: PathBuf::from("x"), launcher_exe: None })
                .unwrap();
        assert_eq!(json, serde_json::json!({ "kind": "winPortableExe", "extractDir": "x", "launcherExe": null }));
    }

    #[test]
    fn bundle_paths_and_identifiers_are_read() {
        assert_eq!(mac_bundle_of(Path::new(APP_EXE)), Some(PathBuf::from("/Applications/ConsensFlow 4.app")));
        assert_eq!(mac_bundle_of(Path::new("/Applications/ConsensFlow 4.app/Contents/Resources/cf-desktop")), None);
        assert_eq!(mac_bundle_of(Path::new("/Applications/Folder/Contents/MacOS/cf-desktop")), None);
        assert!(!is_translocated(Path::new("/Applications/AppTranslocationNot.app")));

        let plist = "<?xml version=\"1.0\"?><plist><dict>\n\t<key>CFBundleName</key>\n\t<string>ConsensFlow 4</string>\n\t<key>CFBundleIdentifier</key>\n\t<string> dev.ngvoicu.consensflow4.candidate </string>\n</dict></plist>";
        assert_eq!(bundle_identifier_from_plist(plist).as_deref(), Some(CANDIDATE_BUNDLE_ID));
        assert_eq!(bundle_identifier_from_plist("<key>CFBundleIdentifier</key><integer>1</integer>"), None);
        assert_eq!(bundle_identifier_from_plist("<key>CFBundleIdentifier</key><string></string>"), None);
        assert_eq!(bundle_identifier_from_plist("<dict></dict>"), None);
    }

    #[test]
    fn this_test_build_detects_itself_as_dev() {
        let env = Env::from_pairs([(TEST_UPDATER_URL_VAR, "http://127.0.0.1:1/feed.json")]);
        assert!(is_dev(&detect_install_kind(&env)));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_disk_facts_of_a_real_bundle_are_read() {
        let root = std::env::temp_dir().join(format!("cf4-install-kind-{}", std::process::id()));
        let bundle = root.join("ConsensFlow 4.app");
        std::fs::create_dir_all(bundle.join("Contents").join("MacOS")).unwrap();
        std::fs::write(
            bundle.join("Contents").join("Info.plist"),
            "<dict><key>CFBundleIdentifier</key><string>dev.ngvoicu.consensflow4</string></dict>",
        )
        .unwrap();
        let facts = mac_facts(&bundle);
        assert_eq!(facts, writable_mac());

        let link = root.join("Linked.app");
        std::os::unix::fs::symlink(&bundle, &link).unwrap();
        assert!(mac_facts(&link).bundle_is_symlink);
        assert!(unix::mount_is_read_only(Path::new("/System")) || !unix::writable(Path::new("/System")));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
