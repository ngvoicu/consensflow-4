//! Runs the verified NSIS setup program over the installed Windows app (`UPD-16b`).
//!
//! The setup program (`scripts/windows-installer.nsi`, `UPD-16a`) is started detached as
//! `"<setup>.exe" /S [/KEEP_HOST] [/RELAUNCH] /D=<install dir>`: silent, leaving a
//! protocol-compatible host running when asked, starting the new window when its files are in
//! place. NSIS reads `/D=` only as the last argument and only unquoted, even when the folder has
//! spaces; a quoted `"/D=…"` is silently ignored and the setup installs to its default folder.
//! Rust's `Command::arg` quotes an argument with a space, so on Windows every argument is passed
//! with `CommandExt::raw_arg`, exactly as [`nsis_arguments`] spells it.
//!
//! The arguments and their checks are plain functions, compiled and tested on every platform.
#![cfg_attr(not(windows), allow(dead_code, reason = "only the Windows window installs with NSIS; tested everywhere"))]

use std::path::{Path, PathBuf};

/// What `launch_nsis_installer` is asked to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WinInstallRequest {
    /// The verified setup program (`…\updates\<asset>.exe`).
    pub installer_path: PathBuf,
    /// The folder the running app was installed to, which the setup installs over.
    pub install_dir: PathBuf,
    /// `/KEEP_HOST`: leave the running cf-host alone (its protocol is compatible with the update).
    pub keep_host: bool,
    /// `/RELAUNCH`: start the installed window once the files are in place.
    pub relaunch: bool,
}

/// What a non-Windows build answers.
#[cfg(not(windows))]
pub const NOT_WINDOWS: &str = "Windows NSIS install is only available on Windows";

/// Characters no argument may carry: they end a Windows command line or cut it short.
fn has_line_break_or_nul(text: &str) -> bool {
    text.chars().any(|c| matches!(c, '\0' | '\r' | '\n'))
}

/// Checks `req` before anything is run: an `.exe` setup program and an install folder that
/// NSIS can read from a final, unquoted `/D=`.
pub fn validate_win_install_request(req: &WinInstallRequest) -> Result<(), String> {
    let installer = req
        .installer_path
        .to_str()
        .ok_or_else(|| format!("The setup program's path is not valid Unicode: {}", req.installer_path.display()))?;
    if installer.is_empty() {
        return Err("No setup program was given.".to_owned());
    }
    if has_line_break_or_nul(installer) || installer.contains('"') {
        return Err(format!("The setup program's path has a character it may not have: {installer:?}"));
    }
    let is_exe = Path::new(installer)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"));
    if !is_exe {
        return Err(format!("The update is not a setup program (.exe): {installer:?}"));
    }

    let dir = req
        .install_dir
        .to_str()
        .ok_or_else(|| format!("The install folder is not valid Unicode: {}", req.install_dir.display()))?;
    if dir.is_empty() {
        return Err("No install folder is known.".to_owned());
    }
    if has_line_break_or_nul(dir) || dir.contains('"') {
        return Err(format!("The install folder has a character NSIS cannot read after /D=: {dir:?}"));
    }
    Ok(())
}

/// The setup program's arguments in order: `/S`, then `/KEEP_HOST` and `/RELAUNCH` when asked,
/// and last `/D=<install dir>`, never quoted.
pub fn nsis_arguments(req: &WinInstallRequest) -> Result<Vec<String>, String> {
    validate_win_install_request(req)?;
    let mut args = vec!["/S".to_owned()];
    if req.keep_host {
        args.push("/KEEP_HOST".to_owned());
    }
    if req.relaunch {
        args.push("/RELAUNCH".to_owned());
    }
    // Validated as Unicode above.
    args.push(format!("/D={}", req.install_dir.to_string_lossy()));
    Ok(args)
}

/// The whole command line Windows is handed: the quoted program, then [`nsis_arguments`]
/// unquoted. (Rust's standard library always quotes the program; the arguments go in raw.)
pub fn build_nsis_raw_command_line(req: &WinInstallRequest) -> Result<String, String> {
    let args = nsis_arguments(req)?;
    Ok(format!("\"{}\" {}", req.installer_path.to_string_lossy(), args.join(" ")))
}

/// Starts the setup program of `req`, detached, and does not wait for it. `on_launched` is
/// called the moment it has started (the swap mark: nothing after it is offered as a retry).
/// The caller then quits, so the setup can replace `cf-desktop.exe` and start it again.
pub fn launch_nsis_installer(req: &WinInstallRequest, on_launched: impl FnOnce()) -> Result<(), String> {
    validate_win_install_request(req)?;
    if !req.installer_path.is_file() {
        return Err(format!("The downloaded setup program is missing: {}", req.installer_path.display()));
    }
    if !req.install_dir.is_dir() {
        return Err(format!("The install folder is missing: {}", req.install_dir.display()));
    }
    spawn_detached(req, on_launched)
}

#[cfg(windows)]
#[allow(clippy::disallowed_methods, reason = "the setup program is started to outlive this window, not run to its end")]
fn spawn_detached(req: &WinInstallRequest, on_launched: impl FnOnce()) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    /// Not attached to this window's console (it has none), so the setup outlives the window.
    /// Not `CREATE_NO_WINDOW`: `/S` already shows nothing, and the setup's `/RELAUNCH` starts
    /// the new window in this desktop session as usual.
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    /// Not in this window's process group: no console control event reaches it.
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

    let line = build_nsis_raw_command_line(req)?;
    let mut command = Command::new(&req.installer_path);
    // Raw, so `/D=<dir with spaces>` is not quoted (NSIS would ignore a quoted one).
    for arg in nsis_arguments(req)? {
        command.raw_arg(arg);
    }
    command
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cf_process::hold_only_the_streams(&mut command);
    let child = cf_process::while_starting(|| command.spawn())
        .map_err(|why| format!("The setup program could not be started ({line}): {why}"))?;
    on_launched();
    // Not waited for: the setup closes this window and outlives it.
    drop(child);
    Ok(())
}

#[cfg(not(windows))]
fn spawn_detached(_req: &WinInstallRequest, _on_launched: impl FnOnce()) -> Result<(), String> {
    Err(NOT_WINDOWS.to_owned())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    const SETUP: &str = r"C:\Users\me\.consensflow4\updates\ConsensFlow-4-4.0.0-alpha.9-setup.exe";
    const DIR: &str = r"C:\Users\me\AppData\Local\Programs\ConsensFlow 4";

    fn request(keep_host: bool, relaunch: bool) -> WinInstallRequest {
        WinInstallRequest { installer_path: PathBuf::from(SETUP), install_dir: PathBuf::from(DIR), keep_host, relaunch }
    }

    #[test]
    fn the_install_folder_is_the_last_unquoted_argument_even_with_spaces() {
        let line = build_nsis_raw_command_line(&request(true, true)).unwrap();
        assert_eq!(
            line,
            format!("\"{SETUP}\" /S /KEEP_HOST /RELAUNCH /D=C:\\Users\\me\\AppData\\Local\\Programs\\ConsensFlow 4")
        );
        assert!(line.ends_with(r" /D=C:\Users\me\AppData\Local\Programs\ConsensFlow 4"));
        assert!(!line.contains("\"/D="), "{line}");
        assert_eq!(line.matches('"').count(), 2, "only the program is quoted: {line}");
        let args = nsis_arguments(&request(true, true)).unwrap();
        assert_eq!(args.last().unwrap(), &format!("/D={DIR}"));
    }

    #[test]
    fn the_flags_follow_the_request_and_silent_is_always_there() {
        let cases = [
            ((false, false), vec!["/S"]),
            ((true, false), vec!["/S", "/KEEP_HOST"]),
            ((false, true), vec!["/S", "/RELAUNCH"]),
            ((true, true), vec!["/S", "/KEEP_HOST", "/RELAUNCH"]),
        ];
        for ((keep_host, relaunch), flags) in cases {
            let args = nsis_arguments(&request(keep_host, relaunch)).unwrap();
            let mut expected: Vec<String> = flags.iter().map(|s| (*s).to_owned()).collect();
            expected.push(format!("/D={DIR}"));
            assert_eq!(args, expected, "keep_host={keep_host} relaunch={relaunch}");
            let line = build_nsis_raw_command_line(&request(keep_host, relaunch)).unwrap();
            assert_eq!(line, format!("\"{SETUP}\" {}", expected.join(" ")));
        }
    }

    #[test]
    fn a_setup_program_must_be_an_exe_with_a_plain_path() {
        for bad in [
            "",
            r"C:\updates\ConsensFlow-4.msi",
            r"C:\updates\ConsensFlow-4.exe.part",
            r"C:\updates\ConsensFlow-4",
            "C:\\updates\\Consens\"Flow.exe",
            "C:\\updates\\a\nb.exe",
            "C:\\updates\\a\rb.exe",
            "C:\\updates\\a\0b.exe",
        ] {
            let req = WinInstallRequest { installer_path: PathBuf::from(bad), ..request(true, true) };
            assert!(validate_win_install_request(&req).is_err(), "expected refusal for {bad:?}");
            assert!(build_nsis_raw_command_line(&req).is_err(), "expected refusal for {bad:?}");
        }
        let upper = WinInstallRequest { installer_path: PathBuf::from(r"C:\u\SETUP.EXE"), ..request(false, false) };
        assert!(validate_win_install_request(&upper).is_ok());
    }

    #[test]
    fn an_install_folder_nsis_cannot_read_after_d_is_refused() {
        for bad in ["", "C:\\Program \"Files\"\\CF4", "C:\\a\nb", "C:\\a\rb", "C:\\a\0b", "\"C:\\CF4\""] {
            let req = WinInstallRequest { install_dir: PathBuf::from(bad), ..request(true, true) };
            assert!(validate_win_install_request(&req).is_err(), "expected refusal for {bad:?}");
            assert!(nsis_arguments(&req).is_err(), "expected refusal for {bad:?}");
        }
    }

    #[test]
    fn nothing_is_run_or_marked_when_the_files_are_not_there() {
        let scratch = std::env::temp_dir().join(format!("cf4-win-install-{}", std::process::id()));
        let req = WinInstallRequest {
            installer_path: scratch.join("missing-setup.exe"),
            install_dir: scratch.join("missing dir"),
            keep_host: true,
            relaunch: true,
        };
        let mut marked = false;
        let outcome = launch_nsis_installer(&req, || marked = true);
        assert!(outcome.unwrap_err().contains("missing"));
        assert!(!marked);
    }

    #[cfg(not(windows))]
    #[test]
    fn elsewhere_than_windows_it_says_so_and_marks_nothing() {
        let scratch = std::env::temp_dir().join(format!("cf4-win-install-ok-{}", std::process::id()));
        std::fs::create_dir_all(&scratch).unwrap();
        let setup = scratch.join("setup.exe");
        std::fs::write(&setup, b"MZ").unwrap();
        let req = WinInstallRequest {
            installer_path: setup.clone(),
            install_dir: scratch.clone(),
            keep_host: false,
            relaunch: true,
        };
        let mut marked = false;
        assert_eq!(launch_nsis_installer(&req, || marked = true).unwrap_err(), NOT_WINDOWS);
        assert!(!marked);
        std::fs::remove_file(&setup).unwrap();
        std::fs::remove_dir(&scratch).unwrap();
    }
}
