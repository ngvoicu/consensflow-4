//! Discover local programs without running a shell. Only an explicit install action starts a process.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use cf_base::env::Env;
use cf_base::paths::{program_on_path, with_after};

use crate::updates::floor;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Platform {
    Mac(Option<u32>),
    Windows,
    Linux,
}

impl Platform {
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::Mac(floor::current_macos_major())
        } else if cfg!(windows) {
            Self::Windows
        } else {
            Self::Linux
        }
    }

    pub fn command_hint(self) -> &'static str {
        match self {
            Self::Mac(_) => "brew install ripgrep",
            Self::Windows => "winget install BurntSushi.ripgrep.MSVC",
            Self::Linux => "sudo apt install ripgrep",
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct Tools {
    pub rg: bool,
    pub installer: Option<PathBuf>,
}

fn search_path(env: &Env, platform: Platform) -> Option<std::ffi::OsString> {
    let mut extra = env.machine_folders().to_vec();
    if let Some(home) = env.user_home() {
        extra.extend([home.join(".cargo/bin"), home.join(".local/bin")]);
    }
    if platform == Platform::Windows {
        if let Some(local) = env.path("LOCALAPPDATA") {
            extra.extend([local.join("Microsoft/WinGet/Links"), local.join("Microsoft/WindowsApps")]);
        }
        if let Some(profile) = env.path("USERPROFILE") {
            extra.push(profile.join("scoop/shims"));
        }
    }
    // An empty PATH entry (including an entirely empty search) means the current directory.
    // Only search absolute directories, even if the app started in a project folder.
    let search = with_after(env.os("PATH"), &extra);
    std::env::join_paths(std::env::split_paths(&search).filter(|p| p.is_absolute())).ok().filter(|s| !s.is_empty())
}

pub(super) fn detect(env: &Env, platform: Platform) -> Tools {
    let Some(search) = search_path(env, platform) else { return Tools::default() };
    #[cfg(unix)]
    let find = |name| {
        use std::os::unix::fs::PermissionsExt;
        // program_on_path stops at the first file. A non-executable file must not mask
        // a working installation in a later directory.
        std::env::split_paths(&search).find_map(|dir| {
            let path = program_on_path(Some(dir.as_os_str()), None, name)?;
            let mode = path.metadata().ok()?.permissions().mode();
            (mode & 0o111 != 0).then_some(path)
        })
    };
    #[cfg(not(unix))]
    let find = |name| program_on_path(Some(&search), env.os("PATHEXT"), name);
    let rg = find("rg").is_some();
    let installer = match platform {
        Platform::Mac(_) => find("brew"),
        Platform::Windows => find("winget.exe"), // Never a .cmd or .bat shim.
        Platform::Linux => None,
    };
    Tools { rg, installer }
}

const INSTALL_TIMEOUT: Duration = Duration::from_secs(180);

#[allow(clippy::disallowed_methods, reason = "fixed installer argv, descriptor isolation and no Windows console")]
fn install_command(env: &Env, platform: Platform, program: &Path) -> Result<Command, String> {
    let mut command = Command::new(program);
    // Helpers started by the package manager must use the same absolute directories.
    command.env("PATH", search_path(env, platform).ok_or("No installation search path available.")?);
    match platform {
        Platform::Mac(_) => {
            command.args(["install", "ripgrep"]).env("HOMEBREW_NO_AUTO_UPDATE", "1").env("HOMEBREW_NO_ENV_HINTS", "1");
        }
        Platform::Windows => {
            command.args([
                "install",
                "--id",
                "BurntSushi.ripgrep.MSVC",
                "--exact",
                "--silent",
                "--accept-package-agreements",
                "--accept-source-agreements",
            ]);
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                command.creation_flags(CREATE_NO_WINDOW);
            }
        }
        Platform::Linux => return Err("Automatic installation is unavailable.".into()),
    }
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    cf_process::hold_only_the_streams(&mut command);
    Ok(command)
}

pub(super) fn install(env: &Env, platform: Platform, program: &Path) -> Result<(), String> {
    let mut command = install_command(env, platform, program)?;
    run(&mut command, INSTALL_TIMEOUT)
}

fn run(command: &mut Command, timeout: Duration) -> Result<(), String> {
    let mut child =
        cf_process::while_starting(|| command.spawn()).map_err(|_| "Could not start the package manager.")?;
    let started = Instant::now();
    let error = loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => return Err(format!("Ripgrep installation failed ({status}).")),
            Err(_) => break "Could not check the package manager's status.",
            Ok(None) if started.elapsed() >= timeout => break "Ripgrep installation timed out.",
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
        }
    };
    let _ = child.kill();
    let _ = child.wait();
    Err(error.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notices::tests::Home;
    use cf_base::env::MACHINE_FOLDERS_VAR;
    use std::fs;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    fn executable(path: &Path) {
        fs::write(path, b"").unwrap();
        #[cfg(unix)]
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn a_missing_or_relative_path_never_searches_the_working_directory() {
        assert!(search_path(&Env::default(), Platform::Windows).is_none());
        for path in ["", ".", "bin"] {
            let env = Env::from_pairs([("PATH", path)]);
            assert!(search_path(&env, Platform::Mac(None)).is_none());
        }
    }

    #[test]
    fn search_uses_the_captured_environment_and_user_install_locations() {
        let home = Home::new();
        let mut env = Env::from_pairs([
            ("PATH", home.0.join("path")),
            (MACHINE_FOLDERS_VAR, home.0.join("machine")),
            ("HOME", home.0.clone()),
            ("USERPROFILE", home.0.join("user")),
            ("LOCALAPPDATA", home.0.join("local")),
        ]);
        env.set("PATHEXT", ".EXE");
        for folder in [
            "path",
            "machine",
            ".cargo/bin",
            ".local/bin",
            "local/Microsoft/WinGet/Links",
            "local/Microsoft/WindowsApps",
            "user/scoop/shims",
        ] {
            let dir = home.0.join(folder);
            fs::create_dir_all(&dir).unwrap();
            let rg = dir.join(format!("rg{}", std::env::consts::EXE_SUFFIX));
            executable(&rg);
            assert!(detect(&env, Platform::Windows).rg, "{folder}");
            fs::remove_file(rg).unwrap();
            assert!(!detect(&env, Platform::Windows).rg);
        }
    }

    #[test]
    fn only_a_native_installer_is_offered_and_winget_batch_files_are_ignored() {
        let home = Home::new();
        let env = Env::from_pairs([(MACHINE_FOLDERS_VAR, &home.0)]);
        let brew = home.0.join(format!("brew{}", std::env::consts::EXE_SUFFIX));
        executable(&brew);
        fs::write(home.0.join("winget.cmd"), b"").unwrap();
        assert_eq!(detect(&env, Platform::Mac(None)).installer, Some(brew));
        assert!(detect(&env, Platform::Windows).installer.is_none());
        let winget = home.0.join("winget.exe");
        executable(&winget);
        assert_eq!(detect(&env, Platform::Windows).installer, Some(winget));
        assert!(detect(&env, Platform::Linux).installer.is_none());
    }

    #[test]
    fn installer_helpers_receive_only_the_filtered_absolute_search_path() {
        let home = Home::new();
        let machine = home.0.join("machine");
        fs::create_dir(&machine).unwrap();
        let path = std::env::join_paths([Path::new("."), Path::new(""), &home.0, Path::new("bin")]).unwrap();
        let env = Env::from_pairs([("PATH", path), (MACHINE_FOLDERS_VAR, machine.clone().into_os_string())]);
        let expected = std::env::join_paths([&home.0, &machine]).unwrap();
        for (platform, program) in [(Platform::Mac(None), "brew"), (Platform::Windows, "winget.exe")] {
            let command = install_command(&env, platform, &home.0.join(program)).unwrap();
            assert!(command.get_envs().any(|(key, value)| key == "PATH" && value == Some(expected.as_os_str())));
            assert!(install_command(&Env::default(), platform, &home.0.join(program)).is_err());
        }
    }

    #[cfg(unix)]
    #[test]
    fn non_executable_rg_and_brew_are_ignored_and_do_not_mask_later_executables() {
        let home = Home::new();
        let later = home.0.join("bin");
        fs::create_dir(&later).unwrap();
        let env = Env::from_pairs([("PATH", std::env::join_paths([&home.0, &later]).unwrap())]);
        for name in ["rg", "brew"] {
            let path = home.0.join(name);
            fs::write(&path, b"").unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o644)).unwrap();
        }
        let missing = detect(&env, Platform::Mac(None));
        assert!(!missing.rg);
        assert!(missing.installer.is_none());
        executable(&later.join("rg"));
        executable(&later.join("brew"));
        let found = detect(&env, Platform::Mac(None));
        assert!(found.rg);
        assert_eq!(found.installer, Some(later.join("brew")));
    }

    #[test]
    fn install_commands_have_fixed_arguments_and_environment_overrides() {
        let home = Home::new();
        let env = Env::from_pairs([("PATH", &home.0)]);
        let brew = install_command(&env, Platform::Mac(None), Path::new("/opt/homebrew/bin/brew")).unwrap();
        assert_eq!(brew.get_program(), "/opt/homebrew/bin/brew");
        assert!(brew.get_args().eq(["install", "ripgrep"]));
        for key in ["HOMEBREW_NO_AUTO_UPDATE", "HOMEBREW_NO_ENV_HINTS"] {
            assert!(brew.get_envs().any(|(name, value)| name == key && value == Some("1".as_ref())));
        }
        let winget = install_command(&env, Platform::Windows, Path::new("winget.exe")).unwrap();
        assert!(winget.get_args().eq([
            "install",
            "--id",
            "BurntSushi.ripgrep.MSVC",
            "--exact",
            "--silent",
            "--accept-package-agreements",
            "--accept-source-agreements",
        ]));
        assert!(install_command(&env, Platform::Linux, Path::new("apt")).is_err());
        assert_eq!(INSTALL_TIMEOUT, Duration::from_secs(180));
    }

    #[cfg(unix)]
    #[test]
    #[allow(clippy::disallowed_methods, reason = "exercise the installer timeout with fixed system test programs")]
    fn installer_handles_timeouts_failure_and_success_without_a_package_manager() {
        let mut stalled = Command::new("/bin/sleep");
        stalled.arg("10");
        cf_process::hold_only_the_streams(&mut stalled);
        let started = Instant::now();
        assert!(run(&mut stalled, Duration::ZERO).unwrap_err().contains("timed out"));
        assert!(started.elapsed() < Duration::from_secs(5));
        for (program, success) in [("/usr/bin/true", true), ("/usr/bin/false", false), ("/missing/installer", false)] {
            let mut command = Command::new(program);
            cf_process::hold_only_the_streams(&mut command);
            assert_eq!(run(&mut command, Duration::from_secs(5)).is_ok(), success);
        }
    }
}
