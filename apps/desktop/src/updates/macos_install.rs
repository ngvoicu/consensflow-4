//! The Mac installer (`UPD-13`): unpacks a verified `.app.tar.gz` beside the installed app,
//! checks the new app completely, then swaps the two in one step with
//! `renameatx_np(RENAME_SWAP)`.
//!
//! Nothing in the installed app is changed until every check has passed. The swap either
//! happens whole or not at all. Once it has happened, nothing can turn it into a failure:
//! removing the old app is best effort, and a failure there is only reported.
//!
//! The steps, in [`install_macos_bundle`]:
//! 1. The installed app must be a real `.app` folder, not a link. Its bundle ID comes from
//!    `plutil`, and its Team ID from `codesign -dvvv`.
//! 2. A private (`0o700`) staging folder is made next to the app, so it is on the same volume.
//!    Only if that fails is it made under `<cf_home>/app/updates`.
//! 3. The archive is unpacked there by [`cf_host::release::unpack_tar_gz_safely`]. Only regular
//!    files and folders are accepted, all under the expected root.
//! 4. The new app's `Info.plist` must give the same bundle ID and `CF4ReleaseVersion` equal to
//!    the expected version, which must be newer than the installed one. The four programs must
//!    be present, and the signature must pass `codesign --verify --deep --strict`. The Team ID
//!    must match the installed app's whenever that app has one. For a notarized install, the
//!    stapled ticket and Gatekeeper's assessment are checked too.
//! 5. The swap, a check that the new program is in place (swapping back if it is not), the
//!    caller's `on_swapped`, and then removal of the old app.

use std::ffi::{CString, OsStr};
use std::fs;
use std::io::{self, Write as _};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Output, Stdio};

use cf_host::desktop_feed::parse_canonical_semver;

/// The root folder inside every macOS release's `.app.tar.gz`, whatever the installed app is
/// named.
pub const DEFAULT_ARCHIVE_ROOT: &str = "ConsensFlow 4.app";
/// The programs every release carries in `Contents/MacOS`.
pub const REQUIRED_EXECUTABLES: [&str; 4] = ["cf-desktop", "cf-host", "cf4", "agent-desktop"];

const PLUTIL: &str = "/usr/bin/plutil";
const CODESIGN: &str = "/usr/bin/codesign";
/// Gatekeeper's assessment, on every Mac. `xcrun stapler` is not used: without Xcode's
/// command-line tools, `/usr/bin/xcrun` is only a shim that asks the person to install them.
const SPCTL: &str = "/usr/sbin/spctl";
/// What `spctl --assess -vv` says of a notarized Developer ID app.
const NOTARIZED_SOURCE: &str = "source=Notarized Developer ID";
/// The ticket `stapler staple` writes into an app.
const STAPLED_TICKET: &str = "Contents/CodeResources";

const STAGE_PREFIX: &str = ".cf4-update-stage-";

/// One install of a verified macOS update.
#[derive(Debug, Clone)]
pub struct MacInstallRequest {
    /// The downloaded `.app.tar.gz`, its SHA-256 already checked.
    pub archive_path: PathBuf,
    /// The app being replaced: an absolute path to a `.app` folder.
    pub installed_bundle: PathBuf,
    /// The release the archive must carry (canonical semver).
    pub expected_version: String,
    /// The release now running (canonical semver). `expected_version` must be newer.
    pub installed_version: String,
    /// `~/.consensflow4`. Used for staging only if the app's own folder cannot take it.
    pub cf_home: PathBuf,
    /// Check notarization (the stapled ticket and Gatekeeper) when the installed app has a
    /// Team ID. `false` for ad-hoc `test-door` smoke tests.
    pub verify_stapler: bool,
    /// The archive's root folder. `None` means [`DEFAULT_ARCHIVE_ROOT`].
    pub archive_root_name: Option<String>,
}

/// A finished install.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacInstallOutcome {
    /// Where the new app now is: the same path as the old one.
    pub bundle_path: PathBuf,
    /// The new app's `CFBundleExecutable`, for the relaunch.
    pub executable_name: String,
    /// Why the old app could not be removed, if it could not. It has already been logged. It
    /// never makes the install fail.
    pub cleanup_warning: Option<String>,
}

/// What the installer reads from an `Info.plist`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlistMetadata {
    pub bundle_id: Option<String>,
    pub executable: Option<String>,
    pub release_version: Option<String>,
}

/// Reads the `TeamIdentifier=` line of `codesign -dvvv`'s output. `not set` (ad-hoc), an empty
/// value, or no line at all gives `None`.
pub fn parse_team_identifier(codesign_output: &str) -> Option<String> {
    codesign_output.lines().find_map(|line| {
        let value = line.trim().strip_prefix("TeamIdentifier=")?.trim();
        (!value.is_empty() && value != "not set").then(|| value.to_owned())
    })
}

/// `CFBundleExecutable` must be a single plain file name: not empty, no `/`, not `.` or `..`,
/// and no control characters (NUL included).
pub fn validate_bundle_executable_name(name: &str) -> Result<(), String> {
    let refuse = || Err(format!("The update's CFBundleExecutable {name:?} is not a plain file name."));
    if name.is_empty() || name.contains('/') || name.chars().any(char::is_control) {
        return refuse();
    }
    let mut components = Path::new(name).components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(only)), None) if only == OsStr::new(name) => Ok(()),
        _ => refuse(),
    }
}

/// Reads the keys the installer needs from the JSON that `plutil -convert json` prints.
pub fn parse_plist_json(json: &[u8]) -> Result<PlistMetadata, String> {
    let value: serde_json::Value =
        serde_json::from_slice(json).map_err(|e| format!("Info.plist could not be read: {e}"))?;
    let object = value.as_object().ok_or_else(|| "Info.plist is not a dictionary.".to_owned())?;
    let text = |key: &str| object.get(key).and_then(serde_json::Value::as_str).map(str::to_owned);
    Ok(PlistMetadata {
        bundle_id: text("CFBundleIdentifier"),
        executable: text("CFBundleExecutable"),
        release_version: text("CF4ReleaseVersion"),
    })
}

/// Checks the new app's `Info.plist` against the installed app's bundle ID and the expected
/// versions. Returns the new app's `CFBundleExecutable`.
pub fn validate_plist_metadata(
    candidate: &PlistMetadata,
    current_bundle_id: &str,
    expected_version: &str,
    installed_version: &str,
) -> Result<String, String> {
    if current_bundle_id.is_empty() {
        return Err("The installed app has no CFBundleIdentifier.".to_owned());
    }
    match candidate.bundle_id.as_deref() {
        Some(id) if id == current_bundle_id => {}
        other => {
            return Err(format!("The update's bundle ID {other:?} is not the installed app's {current_bundle_id:?}."))
        }
    }
    let expected = parse_canonical_semver(expected_version)
        .map_err(|_| format!("{expected_version:?} is not a release version."))?;
    let installed = parse_canonical_semver(installed_version)
        .map_err(|_| format!("{installed_version:?} is not a release version."))?;
    match candidate.release_version.as_deref() {
        Some(version) if version == expected_version => {}
        Some(version) => return Err(format!("The update is version {version:?}, not {expected_version:?}.")),
        None => return Err("The update's Info.plist has no CF4ReleaseVersion.".to_owned()),
    }
    if expected <= installed {
        return Err(format!("{expected_version} is not newer than the installed {installed_version}."));
    }
    let executable =
        candidate.executable.clone().ok_or_else(|| "The update's Info.plist has no CFBundleExecutable.".to_owned())?;
    validate_bundle_executable_name(&executable)?;
    Ok(executable)
}

/// The new app's Team ID must be the installed app's whenever the installed app has one, so an
/// ad-hoc build or another developer's app never replaces a Developer ID app.
pub fn check_team_identifier(installed: Option<&str>, candidate: Option<&str>) -> Result<(), String> {
    match (installed, candidate) {
        (None, _) => Ok(()),
        (Some(want), Some(got)) if want == got => Ok(()),
        (Some(want), got) => Err(format!(
            "The update is signed by team {}, not by the installed app's team {want}.",
            got.unwrap_or("(none: ad-hoc)")
        )),
    }
}

/// The message for a swap that failed. A cross-volume failure (`EXDEV`) says what to do.
pub fn format_swap_error(error: &io::Error) -> String {
    if error.raw_os_error() == Some(libc::EXDEV) {
        return cross_volume_message();
    }
    format!("The app could not be replaced ({error}). The installed app is unchanged.")
}

fn cross_volume_message() -> String {
    "The update could not be staged on the same volume as the app, so it cannot replace it in \
     one step. Move ConsensFlow 4.app to /Applications on your startup disk and retry. The \
     installed app is unchanged."
        .to_owned()
}

/// Installs the update `request` describes. `on_swapped` is called the moment the new app is in
/// place, before the old one is removed, and only then. An `Err` returned without
/// `on_swapped` having been called means the installed app was not touched.
///
/// Blocking: it unpacks, and runs `plutil`, `codesign` and perhaps `spctl`.
pub fn install_macos_bundle(
    request: &MacInstallRequest,
    on_swapped: impl FnOnce(),
) -> Result<MacInstallOutcome, String> {
    let installed = request.installed_bundle.as_path();
    let parent = check_installed_bundle(installed)?;
    let current = read_plist(&installed.join("Contents/Info.plist"))?;
    let current_bundle_id = current.bundle_id.unwrap_or_default();
    let installed_team = read_team_identifier(installed)?;

    let staging = StagingDir::create(&parent, &request.cf_home)?;
    if staging.device()? != fs::metadata(&parent).map_err(|e| describe_io("the app's folder", &e))?.dev() {
        return Err(cross_volume_message());
    }

    let root = request.archive_root_name.as_deref().unwrap_or(DEFAULT_ARCHIVE_ROOT);
    let archive = fs::File::open(&request.archive_path).map_err(|e| describe_io("the downloaded update", &e))?;
    cf_host::release::unpack_tar_gz_safely(io::BufReader::new(archive), staging.path(), Some(root))
        .map_err(|e| format!("The update could not be unpacked: {e}"))?;
    let candidate = staging.path().join(root);

    let executable = validate_candidate(
        &candidate,
        &current_bundle_id,
        installed_team.as_deref(),
        request.verify_stapler,
        &request.expected_version,
        &request.installed_version,
    )?;

    swap_bundles(installed, &candidate).map_err(|e| format_swap_error(&e))?;
    let new_program = installed.join("Contents/MacOS").join(&executable);
    if !is_executable_file(&new_program) {
        // Not expected after the checks above; put the old app back before saying so.
        return match swap_bundles(installed, &candidate) {
            Ok(()) => Err(format!(
                "After the swap {} was missing, so the old app was put back. The installed app is unchanged.",
                new_program.display()
            )),
            Err(back) => {
                on_swapped();
                // The old app is kept where it is: it is the only working copy left.
                let old_app = staging.keep().join(root);
                Err(format!(
                    "After the swap {} was missing, and putting the old app back failed ({back}). The old \
                     app was kept at {}.",
                    new_program.display(),
                    old_app.display()
                ))
            }
        };
    }
    on_swapped();
    let cleanup_warning = staging.close();
    Ok(MacInstallOutcome { bundle_path: installed.to_path_buf(), executable_name: executable, cleanup_warning })
}

/// The installed app must be an absolute path to a real `.app` folder (not a link) in a real
/// folder. Returns that folder.
fn check_installed_bundle(installed: &Path) -> Result<PathBuf, String> {
    if !installed.is_absolute() || installed.extension() != Some(OsStr::new("app")) {
        return Err(format!("{} is not an absolute path to a .app.", installed.display()));
    }
    let meta = fs::symlink_metadata(installed).map_err(|e| describe_io("the installed app", &e))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(format!("{} is not a folder (a link is not replaced).", installed.display()));
    }
    let parent = installed
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| format!("{} has no folder around it.", installed.display()))?;
    if !fs::metadata(parent).map(|m| m.is_dir()).unwrap_or(false) {
        return Err(format!("{} is not a folder.", parent.display()));
    }
    Ok(parent.to_path_buf())
}

/// Every check of the unpacked app, before anything is swapped. Returns its `CFBundleExecutable`.
fn validate_candidate(
    candidate: &Path,
    current_bundle_id: &str,
    installed_team: Option<&str>,
    verify_stapler: bool,
    expected_version: &str,
    installed_version: &str,
) -> Result<String, String> {
    let meta = fs::symlink_metadata(candidate).map_err(|e| describe_io("the unpacked update", &e))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err("The unpacked update is not a folder.".to_owned());
    }
    let plist = read_plist(&candidate.join("Contents/Info.plist"))?;
    let executable = validate_plist_metadata(&plist, current_bundle_id, expected_version, installed_version)?;

    let macos = candidate.join("Contents/MacOS");
    for name in REQUIRED_EXECUTABLES.iter().copied().chain(std::iter::once(executable.as_str())) {
        if !is_executable_file(&macos.join(name)) {
            return Err(format!("The update has no program Contents/MacOS/{name}."));
        }
    }

    let verify = run_tool(
        CODESIGN,
        &[OsStr::new("--verify"), OsStr::new("--deep"), OsStr::new("--strict"), candidate.as_os_str()],
    )?;
    if !verify.status.success() {
        return Err(format!("The update's signature is not valid: {}", output_text(&verify)));
    }
    cf_host::desktop::agent_desktop::verify_macos_app_agent_desktop_manifest_for_update(candidate)?;
    let notices = candidate.join("Contents/Resources/THIRD_PARTY_NOTICES.md");
    if !is_regular_file(&notices) {
        return Err("The update is missing Contents/Resources/THIRD_PARTY_NOTICES.md.".to_owned());
    }
    let notices_text = fs::read_to_string(&notices)
        .map_err(|e| format!("Contents/Resources/THIRD_PARTY_NOTICES.md could not be read: {e}"))?;
    if !notices_text.contains("Apache License") || !notices_text.contains("agent-desktop") {
        return Err(
            "Contents/Resources/THIRD_PARTY_NOTICES.md is missing required Apache-2.0 / agent-desktop notice text."
                .to_owned(),
        );
    }
    let candidate_team = read_team_identifier(candidate)?;
    check_team_identifier(installed_team, candidate_team.as_deref())?;

    if verify_stapler && installed_team.is_some() {
        if !is_regular_file(&candidate.join(STAPLED_TICKET)) {
            return Err("The update carries no stapled notarization ticket.".to_owned());
        }
        let assess = run_tool(
            SPCTL,
            &[
                OsStr::new("--assess"),
                OsStr::new("--type"),
                OsStr::new("execute"),
                OsStr::new("-vv"),
                candidate.as_os_str(),
            ],
        )?;
        let said = output_text(&assess);
        if !assess.status.success() || !said.contains(NOTARIZED_SOURCE) {
            return Err(format!("Gatekeeper does not accept the update as notarized: {said}"));
        }
    }
    Ok(executable)
}

/// Swaps the two paths in one step. Both must exist on the same volume.
fn swap_bundles(a: &Path, b: &Path) -> io::Result<()> {
    let a = path_cstring(a)?;
    let b = path_cstring(b)?;
    // SAFETY: both pointers are to NUL-terminated strings that outlive the call.
    let rc = unsafe { libc::renameatx_np(libc::AT_FDCWD, a.as_ptr(), libc::AT_FDCWD, b.as_ptr(), libc::RENAME_SWAP) };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn path_cstring(path: &Path) -> io::Result<CString> {
    CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "a path holds a NUL byte"))
}

fn read_plist(plist: &Path) -> Result<PlistMetadata, String> {
    let output = run_tool(
        PLUTIL,
        &[OsStr::new("-convert"), OsStr::new("json"), OsStr::new("-o"), OsStr::new("-"), plist.as_os_str()],
    )?;
    if !output.status.success() {
        return Err(format!("{} could not be read: {}", plist.display(), output_text(&output)));
    }
    parse_plist_json(&output.stdout)
}

fn read_team_identifier(bundle: &Path) -> Result<Option<String>, String> {
    let output = run_tool(CODESIGN, &[OsStr::new("-dvvv"), bundle.as_os_str()])?;
    if !output.status.success() {
        return Err(format!("The signature of {} could not be read: {}", bundle.display(), output_text(&output)));
    }
    Ok(parse_team_identifier(&String::from_utf8_lossy(&output.stderr)))
}

/// Runs one of the system's tools (a fixed absolute path, no shell), holding only the standard
/// streams.
#[allow(clippy::disallowed_methods, reason = "fixed system tools run with only the standard streams held")]
fn run_tool(program: &str, args: &[&OsStr]) -> Result<Output, String> {
    let mut command = Command::new(program);
    command.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    cf_process::hold_only_the_streams(&mut command);
    cf_process::while_starting(|| command.spawn())
        .and_then(std::process::Child::wait_with_output)
        .map_err(|e| format!("{program} could not be run: {e}"))
}

fn output_text(output: &Output) -> String {
    let mut text = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    let stdout = String::from_utf8_lossy(&output.stdout);
    if !stdout.trim().is_empty() {
        if !text.is_empty() {
            text.push_str("; ");
        }
        text.push_str(stdout.trim());
    }
    if text.is_empty() {
        text = output.status.to_string();
    }
    text
}

fn is_regular_file(path: &Path) -> bool {
    fs::symlink_metadata(path).map(|m| m.file_type().is_file()).unwrap_or(false)
}

/// A regular file (not a link) its owner may run.
fn is_executable_file(path: &Path) -> bool {
    fs::symlink_metadata(path).map(|m| m.file_type().is_file() && m.permissions().mode() & 0o100 != 0).unwrap_or(false)
}

fn describe_io(what: &str, error: &io::Error) -> String {
    format!("{what} could not be read: {error}")
}

fn log_warning(text: &str) {
    let _ = writeln!(io::stderr(), "consensflow4: updates: {text}");
}

/// The private staging folder: made by `mkdtemp` (so `0o700` and new), removed when closed or
/// dropped. After a swap it holds the old app.
struct StagingDir {
    path: PathBuf,
    removed: bool,
}

impl StagingDir {
    /// Next to the app when its folder takes it (the same volume), otherwise under
    /// `<cf_home>/app/updates`.
    fn create(app_parent: &Path, cf_home: &Path) -> Result<Self, String> {
        let pid = std::process::id();
        match make_temp_dir(&app_parent.join(format!("{STAGE_PREFIX}{pid}-XXXXXX"))) {
            Ok(path) => Ok(Self { path, removed: false }),
            Err(beside) => {
                let fallback = cf_home.join("app/updates");
                fs::create_dir_all(&fallback)
                    .and_then(|()| make_temp_dir(&fallback.join(format!("stage-{pid}-XXXXXX"))))
                    .map(|path| Self { path, removed: false })
                    .map_err(|e| {
                        format!(
                            "No staging folder could be made next to the app ({beside}) or in {} ({e}).",
                            fallback.display()
                        )
                    })
            }
        }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn device(&self) -> Result<u64, String> {
        fs::metadata(&self.path).map(|m| m.dev()).map_err(|e| describe_io("the staging folder", &e))
    }

    /// Leaves the folder and what it holds in place, and returns its path.
    fn keep(mut self) -> PathBuf {
        self.removed = true;
        std::mem::take(&mut self.path)
    }

    /// Removes the folder. A failure is logged and returned as a warning, never as an error.
    fn close(mut self) -> Option<String> {
        self.remove()
    }

    fn remove(&mut self) -> Option<String> {
        if self.removed {
            return None;
        }
        self.removed = true;
        match fs::remove_dir_all(&self.path) {
            Ok(()) => None,
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => {
                let warning = format!("the staging folder {} could not be removed: {e}", self.path.display());
                log_warning(&warning);
                Some(warning)
            }
        }
    }
}

impl Drop for StagingDir {
    fn drop(&mut self) {
        let _ = self.remove();
    }
}

/// `mkdtemp(3)`: a new folder only this user can enter. `template` ends in `XXXXXX`.
fn make_temp_dir(template: &Path) -> io::Result<PathBuf> {
    let mut bytes = template.as_os_str().as_bytes().to_vec();
    if bytes.contains(&0) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "a path holds a NUL byte"));
    }
    bytes.push(0);
    // SAFETY: `bytes` is a writable, NUL-terminated buffer that outlives the call; mkdtemp
    // writes only within it.
    let made = unsafe { libc::mkdtemp(bytes.as_mut_ptr().cast()) };
    if made.is_null() {
        return Err(io::Error::last_os_error());
    }
    bytes.pop();
    Ok(PathBuf::from(OsStr::from_bytes(&bytes)))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::cell::Cell;
    use std::collections::BTreeMap;
    use std::os::unix::ffi::OsStringExt as _;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    // ---- pure helpers ----

    #[test]
    fn the_team_identifier_is_read_from_codesign() {
        let out =
            "Executable=/x\nIdentifier=dev.ngvoicu.consensflow4\nTeamIdentifier=3K53U2H749\nSealed Resources version=2";
        assert_eq!(parse_team_identifier(out).as_deref(), Some("3K53U2H749"));
        assert_eq!(parse_team_identifier("Identifier=x\nTeamIdentifier=not set\n"), None);
        assert_eq!(parse_team_identifier("Identifier=x\nTeamIdentifier=\n"), None);
        assert_eq!(parse_team_identifier("Identifier=x\nSignature=adhoc\n"), None);
        assert_eq!(parse_team_identifier(""), None);
    }

    #[test]
    fn the_executable_name_must_be_one_plain_name() {
        validate_bundle_executable_name("cf-desktop").unwrap();
        validate_bundle_executable_name("ConsensFlow 4").unwrap();
        for bad in ["", "../evil", "a/b", "/bin/sh", ".", "..", "a\0b", "\0", "cf-desktop/", "a\nb", "./a"] {
            assert!(validate_bundle_executable_name(bad).is_err(), "{bad:?}");
        }
    }

    fn meta(id: Option<&str>, exe: Option<&str>, version: Option<&str>) -> PlistMetadata {
        PlistMetadata {
            bundle_id: id.map(str::to_owned),
            executable: exe.map(str::to_owned),
            release_version: version.map(str::to_owned),
        }
    }

    const ID: &str = "dev.ngvoicu.consensflow4";

    #[test]
    fn the_plist_must_name_the_same_app_and_a_newer_expected_version() {
        let good = meta(Some(ID), Some("cf-desktop"), Some("4.0.0-alpha.7"));
        assert_eq!(validate_plist_metadata(&good, ID, "4.0.0-alpha.7", "4.0.0-alpha.6").unwrap(), "cf-desktop");
        assert_eq!(
            validate_plist_metadata(&meta(Some(ID), Some("cf-desktop"), Some("4.0.0")), ID, "4.0.0", "4.0.0-alpha.6")
                .unwrap(),
            "cf-desktop"
        );

        // Downgrade and the same version.
        let older = meta(Some(ID), Some("cf-desktop"), Some("4.0.0-alpha.5"));
        assert!(validate_plist_metadata(&older, ID, "4.0.0-alpha.5", "4.0.0-alpha.6").is_err());
        let same = meta(Some(ID), Some("cf-desktop"), Some("4.0.0-alpha.6"));
        assert!(validate_plist_metadata(&same, ID, "4.0.0-alpha.6", "4.0.0-alpha.6").is_err());
        // The archive carries another version than the feed promised.
        assert!(validate_plist_metadata(&good, ID, "4.0.0-alpha.8", "4.0.0-alpha.6").is_err());
        // Wrong, missing or empty bundle IDs.
        assert!(validate_plist_metadata(
            &meta(Some("com.evil"), Some("cf-desktop"), Some("4.0.0-alpha.7")),
            ID,
            "4.0.0-alpha.7",
            "4.0.0-alpha.6"
        )
        .is_err());
        assert!(validate_plist_metadata(
            &meta(None, Some("cf-desktop"), Some("4.0.0-alpha.7")),
            ID,
            "4.0.0-alpha.7",
            "4.0.0-alpha.6"
        )
        .is_err());
        assert!(validate_plist_metadata(&good, "", "4.0.0-alpha.7", "4.0.0-alpha.6").is_err());
        // No CF4ReleaseVersion (CFBundleShortVersionString is not read).
        assert!(validate_plist_metadata(
            &meta(Some(ID), Some("cf-desktop"), None),
            ID,
            "4.0.0-alpha.7",
            "4.0.0-alpha.6"
        )
        .is_err());
        // Non-canonical versions.
        let v = meta(Some(ID), Some("cf-desktop"), Some("v4.0.0"));
        assert!(validate_plist_metadata(&v, ID, "v4.0.0", "4.0.0-alpha.6").is_err());
        assert!(validate_plist_metadata(&good, ID, "4.0.0-alpha.7", "4.0").is_err());
        // A bad or missing executable name.
        assert!(validate_plist_metadata(
            &meta(Some(ID), Some("../evil"), Some("4.0.0-alpha.7")),
            ID,
            "4.0.0-alpha.7",
            "4.0.0-alpha.6"
        )
        .is_err());
        assert!(validate_plist_metadata(
            &meta(Some(ID), None, Some("4.0.0-alpha.7")),
            ID,
            "4.0.0-alpha.7",
            "4.0.0-alpha.6"
        )
        .is_err());
    }

    #[test]
    fn plutil_json_is_read() {
        let json = br#"{"CFBundleIdentifier":"dev.ngvoicu.consensflow4","CFBundleExecutable":"cf-desktop","CF4ReleaseVersion":"4.0.0-alpha.7","CFBundleVersion":"812","LSMinimumSystemVersion":"13.0"}"#;
        assert_eq!(parse_plist_json(json).unwrap(), meta(Some(ID), Some("cf-desktop"), Some("4.0.0-alpha.7")));
        assert_eq!(parse_plist_json(br#"{"CF4ReleaseVersion":7}"#).unwrap(), PlistMetadata::default());
        assert!(parse_plist_json(b"[]").is_err());
        assert!(parse_plist_json(b"not json").is_err());
    }

    #[test]
    fn the_team_must_match_when_the_installed_app_has_one() {
        check_team_identifier(None, None).unwrap();
        check_team_identifier(None, Some("3K53U2H749")).unwrap();
        check_team_identifier(Some("3K53U2H749"), Some("3K53U2H749")).unwrap();
        assert!(check_team_identifier(Some("3K53U2H749"), None).is_err(), "ad-hoc never replaces Developer ID");
        assert!(check_team_identifier(Some("3K53U2H749"), Some("ABCDE12345")).is_err());
    }

    #[test]
    fn a_cross_volume_swap_says_what_to_do() {
        let text = format_swap_error(&io::Error::from_raw_os_error(libc::EXDEV));
        assert!(text.contains("/Applications"), "{text}");
        assert!(text.contains("same volume"), "{text}");
        let other = format_swap_error(&io::Error::from_raw_os_error(libc::EACCES));
        assert!(!other.contains("/Applications"), "{other}");
        assert!(other.contains("unchanged"), "{other}");
    }

    // ---- real bundles, real codesign, real renameatx_np ----

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    /// A folder of the test's own, removed (permissions restored first) when dropped.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let n = NEXT.fetch_add(1, Ordering::SeqCst);
            let dir = std::env::temp_dir().join(format!("cf4-macinstall-{}-{n}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            // The real path: /var is a link to /private/var.
            Self(fs::canonicalize(&dir).unwrap())
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = cf_process::Program::new("/bin/chmod").args(["-R", "u+rwx"]).arg(&self.0).output();
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    struct BundleSpec<'a> {
        id: &'a str,
        version: &'a str,
        sign: bool,
        executables: &'a [&'a str],
        write_agent_desktop_manifest: bool,
        agent_desktop_manifest_override: Option<serde_json::Value>,
    }

    impl<'a> BundleSpec<'a> {
        fn good(version: &'a str) -> Self {
            Self {
                id: ID,
                version,
                sign: true,
                executables: &REQUIRED_EXECUTABLES,
                write_agent_desktop_manifest: true,
                agent_desktop_manifest_override: None,
            }
        }
    }

    fn run_ok(program: &str, args: &[&OsStr]) {
        let out = cf_process::Program::new(program).args(args.iter().copied()).output().unwrap();
        assert!(out.success(), "{program} {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }

    fn write_ad_manifest_for_bundle(at: &Path, override_json: Option<&serde_json::Value>) {
        let ad = at.join("Contents/MacOS/agent-desktop");
        if !ad.is_file() {
            return;
        }
        let out = cf_process::Program::new("/usr/bin/shasum").args(["-a", "256"]).arg(&ad).output().unwrap();
        assert!(out.success(), "shasum failed: {}", String::from_utf8_lossy(&out.stderr));
        let sha = String::from_utf8_lossy(&out.stdout).split_whitespace().next().unwrap().to_owned();
        let mut manifest = override_json.cloned().unwrap_or_else(|| {
            serde_json::json!({
                "schemaVersion": 1,
                "cf4Reviewed": true,
                "macLegacySweepRemoved": true,
                "cf4PatchRevision": cf_host::desktop::agent_desktop::REVIEWED_PATCH_REVISION,
                "features": cf_host::desktop::agent_desktop::ALL_REVIEWED_FEATURES,
            })
        });
        if manifest.get("sha256").is_none() {
            manifest["sha256"] = serde_json::Value::String(sha);
        }
        fs::write(
            at.join("Contents/Resources/agent-desktop.manifest.json"),
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();
    }

    /// A synthetic ad-hoc signed `.app` at `at`: four Mach-O programs (copies of /usr/bin/true),
    /// an Info.plist, a reviewed `agent-desktop.manifest.json`, and a resource naming its version.
    fn make_bundle(at: &Path, spec: &BundleSpec<'_>) {
        let macos = at.join("Contents/MacOS");
        fs::create_dir_all(&macos).unwrap();
        fs::create_dir_all(at.join("Contents/Resources")).unwrap();
        fs::write(at.join("Contents/Resources/version.txt"), spec.version).unwrap();
        fs::write(
            at.join("Contents/Resources/THIRD_PARTY_NOTICES.md"),
            "vercel-labs/agent-desktop\nApache License, Version 2.0\n",
        )
        .unwrap();
        let plist = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>{}</string>
<key>CFBundleExecutable</key><string>cf-desktop</string>
<key>CFBundleName</key><string>ConsensFlow 4</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>4.0.0</string>
<key>CFBundleVersion</key><string>1</string>
<key>CF4ReleaseVersion</key><string>{}</string>
</dict></plist>
"#,
            spec.id, spec.version
        );
        fs::write(at.join("Contents/Info.plist"), plist).unwrap();
        for name in spec.executables {
            let program = macos.join(name);
            fs::copy("/usr/bin/true", &program).unwrap();
            fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        }
        if !spec.sign {
            // The copies still carry Apple's signature of /usr/bin/true: take it off.
            for name in spec.executables {
                let program = macos.join(name);
                run_ok(CODESIGN, &[OsStr::new("--remove-signature"), program.as_os_str()]);
            }
            if spec.write_agent_desktop_manifest {
                write_ad_manifest_for_bundle(at, spec.agent_desktop_manifest_override.as_ref());
            }
        } else {
            for name in spec.executables.iter().filter(|n| **n != "cf-desktop") {
                let program = macos.join(name);
                run_ok(CODESIGN, &[OsStr::new("--force"), OsStr::new("--sign"), OsStr::new("-"), program.as_os_str()]);
            }
            if spec.write_agent_desktop_manifest {
                write_ad_manifest_for_bundle(at, spec.agent_desktop_manifest_override.as_ref());
            }
            run_ok(CODESIGN, &[OsStr::new("--force"), OsStr::new("--sign"), OsStr::new("-"), at.as_os_str()]);
        }
    }

    /// `ConsensFlow 4.app` as a ustar `.tar.gz`, as the release packs it.
    fn make_archive(scratch: &Path, spec: &BundleSpec<'_>, tamper: impl FnOnce(&Path)) -> PathBuf {
        let src = scratch.join("src");
        let app = src.join(DEFAULT_ARCHIVE_ROOT);
        make_bundle(&app, spec);
        tamper(&app);
        let archive = scratch.join("update.app.tar.gz");
        let out = cf_process::Program::new("/usr/bin/tar")
            .env("COPYFILE_DISABLE", "1")
            .args(["--format", "ustar", "--no-mac-metadata", "--no-xattrs", "-czf"])
            .arg(&archive)
            .arg("-C")
            .arg(&src)
            .arg(DEFAULT_ARCHIVE_ROOT)
            .output()
            .unwrap();
        assert!(out.success(), "tar: {}", String::from_utf8_lossy(&out.stderr));
        archive
    }

    /// Every file under `dir` (links read as links), for byte-identical comparison.
    fn snapshot_tree(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        fn walk(root: &Path, dir: &Path, into: &mut BTreeMap<PathBuf, Vec<u8>>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                let rel = path.strip_prefix(root).unwrap().to_path_buf();
                let meta = fs::symlink_metadata(&path).unwrap();
                if meta.file_type().is_symlink() {
                    into.insert(rel, fs::read_link(&path).unwrap().into_os_string().into_vec());
                } else if meta.is_dir() {
                    into.insert(rel, b"<dir>".to_vec());
                    walk(root, &path, into);
                } else {
                    let mut bytes = fs::read(&path).unwrap();
                    bytes.extend_from_slice(format!("<mode {:o}>", meta.permissions().mode()).as_bytes());
                    into.insert(rel, bytes);
                }
            }
        }
        let mut map = BTreeMap::new();
        walk(dir, dir, &mut map);
        map
    }

    fn stage_leftovers(dir: &Path) -> Vec<String> {
        fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with(STAGE_PREFIX))
            .collect()
    }

    struct Setup {
        scratch: Scratch,
        installed: PathBuf,
        apps: PathBuf,
    }

    /// An installed ad-hoc `ConsensFlow 4.app` of 4.0.0-alpha.6 in `<scratch>/Applications`.
    fn setup(name: &str) -> Setup {
        let scratch = Scratch::new(name);
        let apps = scratch.0.join("Applications");
        let installed = apps.join(DEFAULT_ARCHIVE_ROOT);
        make_bundle(&installed, &BundleSpec::good("4.0.0-alpha.6"));
        Setup { scratch, installed, apps }
    }

    fn request(setup: &Setup, archive: PathBuf, expected: &str) -> MacInstallRequest {
        MacInstallRequest {
            archive_path: archive,
            installed_bundle: setup.installed.clone(),
            expected_version: expected.to_owned(),
            installed_version: "4.0.0-alpha.6".to_owned(),
            cf_home: setup.scratch.0.join("home/.consensflow4"),
            verify_stapler: false,
            archive_root_name: None,
        }
    }

    #[test]
    fn a_valid_update_is_swapped_in_and_the_old_app_removed() {
        let s = setup("valid");
        let archive = make_archive(&s.scratch.0, &BundleSpec::good("4.0.0-alpha.7"), |_| {});
        let before_inode = fs::metadata(&s.installed).unwrap().ino();
        let swapped = Cell::new(false);
        let outcome = install_macos_bundle(&request(&s, archive, "4.0.0-alpha.7"), || swapped.set(true)).unwrap();

        assert!(swapped.get());
        assert_eq!(outcome.bundle_path, s.installed);
        assert_eq!(outcome.executable_name, "cf-desktop");
        assert_eq!(outcome.cleanup_warning, None);
        assert_eq!(fs::read_to_string(s.installed.join("Contents/Resources/version.txt")).unwrap(), "4.0.0-alpha.7");
        assert_eq!(
            read_plist(&s.installed.join("Contents/Info.plist")).unwrap().release_version.as_deref(),
            Some("4.0.0-alpha.7")
        );
        assert_ne!(fs::metadata(&s.installed).unwrap().ino(), before_inode, "a different folder is now at the path");
        assert!(stage_leftovers(&s.apps).is_empty(), "staging left behind: {:?}", stage_leftovers(&s.apps));
        assert!(!s.scratch.0.join("home").exists(), "the fallback staging was not needed");
        // The installed app still verifies.
        run_ok(
            CODESIGN,
            &[OsStr::new("--verify"), OsStr::new("--deep"), OsStr::new("--strict"), s.installed.as_os_str()],
        );
    }

    #[test]
    fn a_renamed_installed_app_is_replaced_from_the_standard_archive_root() {
        let scratch = Scratch::new("renamed");
        let apps = scratch.0.join("Applications");
        let installed = apps.join("MyCF4.app");
        make_bundle(&installed, &BundleSpec::good("4.0.0-alpha.6"));
        let s = Setup { scratch, installed, apps };
        let archive = make_archive(&s.scratch.0, &BundleSpec::good("4.0.0-alpha.7"), |_| {});
        let outcome = install_macos_bundle(&request(&s, archive, "4.0.0-alpha.7"), || {}).unwrap();
        assert_eq!(outcome.bundle_path, s.installed);
        assert_eq!(fs::read_to_string(s.installed.join("Contents/Resources/version.txt")).unwrap(), "4.0.0-alpha.7");
        assert!(stage_leftovers(&s.apps).is_empty());
    }

    /// Each bad update fails before the swap: the installed app is byte-identical, `on_swapped`
    /// is not called, and no staging folder is left.
    fn assert_refused(name: &str, spec: BundleSpec<'_>, expected: &str, tamper: impl FnOnce(&Path), why: &str) {
        let s = setup(name);
        let archive = make_archive(&s.scratch.0, &spec, tamper);
        let before = snapshot_tree(&s.installed);
        let swapped = Cell::new(false);
        let error = install_macos_bundle(&request(&s, archive, expected), || swapped.set(true)).unwrap_err();
        assert!(error.contains(why), "{name}: {error}");
        assert!(!swapped.get(), "{name}");
        assert_eq!(snapshot_tree(&s.installed), before, "{name}: the installed app changed");
        assert_eq!(fs::read_to_string(s.installed.join("Contents/Resources/version.txt")).unwrap(), "4.0.0-alpha.6");
        assert!(stage_leftovers(&s.apps).is_empty(), "{name}: staging left behind");
    }

    #[test]
    fn an_unsigned_update_is_refused_before_the_swap() {
        let spec = BundleSpec { sign: false, ..BundleSpec::good("4.0.0-alpha.7") };
        assert_refused("unsigned", spec, "4.0.0-alpha.7", |_| {}, "signature is not valid");
    }

    #[test]
    fn a_tampered_program_is_refused_before_the_swap() {
        let tamper = |app: &Path| {
            let mut f = fs::OpenOptions::new().append(true).open(app.join("Contents/MacOS/cf-host")).unwrap();
            f.write_all(b"tampered").unwrap();
        };
        assert_refused(
            "tampered",
            BundleSpec::good("4.0.0-alpha.7"),
            "4.0.0-alpha.7",
            tamper,
            "signature is not valid",
        );
    }

    #[test]
    fn a_tampered_resource_is_refused_before_the_swap() {
        let tamper = |app: &Path| fs::write(app.join("Contents/Resources/version.txt"), "evil").unwrap();
        assert_refused(
            "resource",
            BundleSpec::good("4.0.0-alpha.7"),
            "4.0.0-alpha.7",
            tamper,
            "signature is not valid",
        );
    }

    #[test]
    fn another_bundle_id_is_refused_before_the_swap() {
        let spec = BundleSpec { id: "com.example.evil", ..BundleSpec::good("4.0.0-alpha.7") };
        assert_refused("bundle-id", spec, "4.0.0-alpha.7", |_| {}, "bundle ID");
    }

    #[test]
    fn a_downgrade_is_refused_before_the_swap() {
        assert_refused("downgrade", BundleSpec::good("4.0.0-alpha.5"), "4.0.0-alpha.5", |_| {}, "not newer");
    }

    #[test]
    fn another_version_than_expected_is_refused_before_the_swap() {
        assert_refused("mismatch", BundleSpec::good("4.0.0-alpha.8"), "4.0.0-alpha.7", |_| {}, "not \"4.0.0-alpha.7\"");
    }

    #[test]
    fn a_missing_program_is_refused_before_the_swap() {
        let spec = BundleSpec {
            executables: &["cf-desktop", "cf-host", "agent-desktop"],
            ..BundleSpec::good("4.0.0-alpha.7")
        };
        assert_refused("missing-cf4", spec, "4.0.0-alpha.7", |_| {}, "Contents/MacOS/cf4");

        let no_ad = BundleSpec { executables: &["cf-desktop", "cf-host", "cf4"], ..BundleSpec::good("4.0.0-alpha.7") };
        assert_refused("missing-agent-desktop", no_ad, "4.0.0-alpha.7", |_| {}, "Contents/MacOS/agent-desktop");

        let no_manifest = BundleSpec { write_agent_desktop_manifest: false, ..BundleSpec::good("4.0.0-alpha.7") };
        assert_refused(
            "missing-agent-desktop-manifest",
            no_manifest,
            "4.0.0-alpha.7",
            |_| {},
            "Contents/Resources/agent-desktop.manifest.json",
        );
    }

    #[test]
    fn an_update_with_a_newer_agent_desktop_patch_revision_and_features_is_accepted() {
        let s = setup("newer-ad-rev");
        let spec = BundleSpec {
            agent_desktop_manifest_override: Some(serde_json::json!({
                "schemaVersion": 2,
                "cf4Reviewed": true,
                "macLegacySweepRemoved": true,
                "cf4PatchRevision": cf_host::desktop::agent_desktop::REVIEWED_PATCH_REVISION + 1,
                "features": ["safe-find-stdin", "future-capability"],
                "extraField": true,
            })),
            ..BundleSpec::good("4.0.0-alpha.7")
        };
        let archive = make_archive(&s.scratch.0, &spec, |_| {});
        let swapped = Cell::new(false);
        let outcome = install_macos_bundle(&request(&s, archive, "4.0.0-alpha.7"), || swapped.set(true)).unwrap();
        assert!(swapped.get());
        assert_eq!(outcome.bundle_path, s.installed);
        assert_eq!(fs::read_to_string(s.installed.join("Contents/Resources/version.txt")).unwrap(), "4.0.0-alpha.7");
    }

    #[test]
    fn an_update_with_an_older_agent_desktop_patch_revision_is_refused_before_the_swap() {
        let downgrade = BundleSpec {
            agent_desktop_manifest_override: Some(serde_json::json!({
                "schemaVersion": 1,
                "cf4Reviewed": true,
                "macLegacySweepRemoved": true,
                "cf4PatchRevision": cf_host::desktop::agent_desktop::REVIEWED_PATCH_REVISION - 1,
                "features": cf_host::desktop::agent_desktop::ALL_REVIEWED_FEATURES,
            })),
            ..BundleSpec::good("4.0.0-alpha.7")
        };
        assert_refused("downgraded-ad-rev", downgrade, "4.0.0-alpha.7", |_| {}, "older than installed revision");

        let unrevisioned = BundleSpec {
            agent_desktop_manifest_override: Some(serde_json::json!({
                "schemaVersion": 1,
                "cf4Reviewed": true,
                "macLegacySweepRemoved": true,
            })),
            ..BundleSpec::good("4.0.0-alpha.7")
        };
        assert_refused("unrevisioned-ad-manifest", unrevisioned, "4.0.0-alpha.7", |_| {}, "missing cf4PatchRevision");
    }

    #[test]
    fn an_archive_with_another_root_is_refused_before_the_swap() {
        let s = setup("root");
        let archive = make_archive(&s.scratch.0, &BundleSpec::good("4.0.0-alpha.7"), |_| {});
        let before = snapshot_tree(&s.installed);
        let mut req = request(&s, archive, "4.0.0-alpha.7");
        req.archive_root_name = Some("Other.app".to_owned());
        let swapped = Cell::new(false);
        let error = install_macos_bundle(&req, || swapped.set(true)).unwrap_err();
        assert!(error.contains("could not be unpacked"), "{error}");
        assert!(!swapped.get());
        assert_eq!(snapshot_tree(&s.installed), before);
        assert!(stage_leftovers(&s.apps).is_empty());
    }

    #[test]
    fn a_linked_installed_app_is_refused() {
        let s = setup("symlink");
        let link = s.apps.join("Linked.app");
        std::os::unix::fs::symlink(&s.installed, &link).unwrap();
        let archive = make_archive(&s.scratch.0, &BundleSpec::good("4.0.0-alpha.7"), |_| {});
        let before = snapshot_tree(&s.installed);
        let mut req = request(&s, archive, "4.0.0-alpha.7");
        req.installed_bundle = link.clone();
        let swapped = Cell::new(false);
        let error = install_macos_bundle(&req, || swapped.set(true)).unwrap_err();
        assert!(error.contains("a link is not replaced"), "{error}");
        assert!(!swapped.get());
        assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(snapshot_tree(&s.installed), before);
        assert!(stage_leftovers(&s.apps).is_empty());
    }

    #[test]
    fn a_relative_or_non_app_path_is_refused() {
        assert!(check_installed_bundle(Path::new("ConsensFlow 4.app")).is_err());
        assert!(check_installed_bundle(Path::new("/Applications")).is_err());
        assert!(check_installed_bundle(Path::new("/nonexistent-cf4-test/ConsensFlow 4.app")).is_err());
    }

    #[test]
    fn a_failed_cleanup_after_the_swap_is_only_a_warning() {
        let s = setup("cleanup");
        // The old app's Resources folder cannot be emptied, so removing the old app fails.
        let resources = s.installed.join("Contents/Resources");
        fs::set_permissions(&resources, fs::Permissions::from_mode(0o555)).unwrap();
        let archive = make_archive(&s.scratch.0, &BundleSpec::good("4.0.0-alpha.7"), |_| {});
        let swapped = Cell::new(false);
        let outcome = install_macos_bundle(&request(&s, archive, "4.0.0-alpha.7"), || swapped.set(true)).unwrap();
        assert!(swapped.get());
        let warning = outcome.cleanup_warning.expect("the removal should have failed");
        assert!(warning.contains("could not be removed"), "{warning}");
        assert_eq!(fs::read_to_string(s.installed.join("Contents/Resources/version.txt")).unwrap(), "4.0.0-alpha.7");
        // The old app is what is left in the staging folder.
        let left = stage_leftovers(&s.apps);
        assert_eq!(left.len(), 1, "{left:?}");
        let old = s.apps.join(&left[0]).join(DEFAULT_ARCHIVE_ROOT);
        assert_eq!(fs::read_to_string(old.join("Contents/Resources/version.txt")).unwrap(), "4.0.0-alpha.6");
    }

    #[test]
    fn the_swap_primitive_exchanges_two_folders_atomically() {
        let scratch = Scratch::new("swap");
        let a = scratch.0.join("a.app");
        let b = scratch.0.join("b.app");
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::write(a.join("which"), "a").unwrap();
        fs::write(b.join("which"), "b").unwrap();
        swap_bundles(&a, &b).unwrap();
        assert_eq!(fs::read_to_string(a.join("which")).unwrap(), "b");
        assert_eq!(fs::read_to_string(b.join("which")).unwrap(), "a");
        let missing = swap_bundles(&a, &scratch.0.join("missing.app")).unwrap_err();
        assert_eq!(missing.raw_os_error(), Some(libc::ENOENT));
        assert_eq!(fs::read_to_string(a.join("which")).unwrap(), "b");
    }

    #[test]
    fn staging_is_private_and_removed_on_drop() {
        let scratch = Scratch::new("stage");
        let staging = StagingDir::create(&scratch.0, &scratch.0.join("home")).unwrap();
        let path = staging.path().to_path_buf();
        assert!(path.file_name().unwrap().to_string_lossy().starts_with(STAGE_PREFIX));
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o700);
        drop(staging);
        assert!(!path.exists());
    }

    #[test]
    fn staging_falls_back_to_cf_home_when_the_app_folder_is_closed() {
        let scratch = Scratch::new("fallback");
        let closed = scratch.0.join("closed");
        fs::create_dir_all(&closed).unwrap();
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o555)).unwrap();
        let home = scratch.0.join("home");
        let staging = StagingDir::create(&closed, &home).unwrap();
        assert!(staging.path().starts_with(home.join("app/updates")));
        assert!(staging.close().is_none());
    }
}
