//! The relaunch after a Mac update (`UPD-14`): once the new `.app` has been swapped in, the
//! window arms a [`RelaunchTarget`], and [`relaunch_once`] starts a small detached `/bin/sh`
//! helper and ends this process. The helper waits for this process to be gone, then asks
//! LaunchServices to open the app again with `/usr/bin/open` (never `-n`: no second instance,
//! and the app is registered as macOS registers any app the person opens).
//!
//! Every path reaches the helper as a positional argument (`"$1"` the bundle, `"$2"` its
//! program, `"$3"` the old process id), and `CONSENSFLOW4_HOME` / `CF4_SOCKET` as its
//! environment: nothing the window knows is ever written into the script's text.
//!
//! When `open` fails four times (at once, then after 0.5 s, 1 s and 2 s), the helper starts the
//! program itself. Each outcome goes to the system log under `consensflow4-updater`.

use std::io::Write as _;
use std::os::unix::process::CommandExt as _;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

/// The shell the helper runs in.
const SH: &str = "/bin/sh";
/// The helper's `$0`, as `ps` shows it.
const HELPER_NAME: &str = "cf4-relaunch";

/// The relaunch armed after the swap, at most one per process.
static INSTALLED: OnceLock<RelaunchTarget> = OnceLock::new();
/// Set by the first [`relaunch_once`]; any later call only waits for the exit.
static RELAUNCHING: AtomicBool = AtomicBool::new(false);

/// What to open again once this process has ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelaunchTarget {
    /// The swapped-in `.app`, at the path the old one had.
    pub bundle_path: PathBuf,
    /// Its `CFBundleExecutable`.
    pub executable_name: String,
    /// This process, which the helper waits for.
    pub old_pid: u32,
    /// `CONSENSFLOW4_HOME`, when the window was started with one.
    pub cf_home: Option<PathBuf>,
    /// `CF4_SOCKET`, when the window was started with one.
    pub cf_socket: Option<PathBuf>,
    /// Start the program directly instead of through LaunchServices, so a smoke test never
    /// meets the person's own installed app. Honoured in `test-door` builds only.
    pub direct_smoke_relaunch: bool,
}

impl RelaunchTarget {
    /// The program inside the bundle.
    pub fn executable_path(&self) -> PathBuf {
        self.bundle_path.join("Contents").join("MacOS").join(&self.executable_name)
    }

    /// Whether the helper starts the program itself. Always `false` outside `test-door` builds.
    pub fn direct(&self) -> bool {
        #[cfg(feature = "test-door")]
        {
            self.direct_smoke_relaunch
        }
        #[cfg(not(feature = "test-door"))]
        {
            false
        }
    }
}

/// The helper's script, run as `/bin/sh -c <script> cf4-relaunch <bundle> <program> <old pid>`.
/// It names no path: those are `"$1"`, `"$2"` and `"$3"`.
pub fn build_relaunch_script(target: &RelaunchTarget) -> String {
    const WAIT: &str = r#"bundle=$1
exe=$2
old=$3
ticks=0
while kill -0 "$old" 2>/dev/null; do
  if [ "$ticks" -ge 150 ]; then
    /usr/bin/logger -t consensflow4-updater "the old window (pid $old) is still running after 15s; relaunching anyway"
    break
  fi
  /bin/sleep 0.1
  ticks=$((ticks + 1))
done
"#;
    const DIRECT: &str = r#""$exe" </dev/null >/dev/null 2>&1 &
/usr/bin/logger -t consensflow4-updater "relaunched $exe directly (test-door smoke)"
exit 0
"#;
    const LAUNCH_SERVICES: &str = r#"set -- "$bundle"
if [ -n "${CF4_SOCKET:-}" ]; then
  set -- --env "CF4_SOCKET=$CF4_SOCKET" "$@"
fi
if [ -n "${CONSENSFLOW4_HOME:-}" ]; then
  set -- --env "CONSENSFLOW4_HOME=$CONSENSFLOW4_HOME" "$@"
fi
for pause in 0 0.5 1 2; do
  if [ "$pause" != 0 ]; then
    /bin/sleep "$pause"
  fi
  if /usr/bin/open "$@" </dev/null >/dev/null 2>&1; then
    /usr/bin/logger -t consensflow4-updater "relaunched $bundle"
    exit 0
  fi
done
/usr/bin/logger -t consensflow4-updater "/usr/bin/open could not open $bundle; starting $exe directly"
"$exe" </dev/null >/dev/null 2>&1 &
exit 0
"#;
    let rest = if target.direct() { DIRECT } else { LAUNCH_SERVICES };
    format!("{WAIT}{rest}")
}

/// The helper's command: the script, its positional arguments, and an environment carrying
/// exactly the target's `CONSENSFLOW4_HOME` and `CF4_SOCKET`.
#[allow(clippy::disallowed_methods, reason = "the relaunch helper is started to outlive this process")]
fn helper_command(target: &RelaunchTarget) -> Command {
    let mut command = Command::new(SH);
    command
        .arg("-c")
        .arg(build_relaunch_script(target))
        .arg(HELPER_NAME)
        .arg(&target.bundle_path)
        .arg(target.executable_path())
        .arg(target.old_pid.to_string())
        .env_remove("CONSENSFLOW4_HOME")
        .env_remove("CF4_SOCKET")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(home) = &target.cf_home {
        command.env("CONSENSFLOW4_HOME", home);
    }
    if let Some(socket) = &target.cf_socket {
        command.env("CF4_SOCKET", socket);
    }
    command
}

/// Starts the helper in a session of its own, holding only `/dev/null` as its streams, and
/// does not wait for it.
fn spawn_detached(target: &RelaunchTarget) -> std::io::Result<()> {
    let mut command = helper_command(target);
    // SAFETY: `setsid` is async-signal-safe; the hook allocates nothing and takes no lock.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    cf_process::hold_only_the_streams(&mut command);
    cf_process::while_starting(|| command.spawn()).map(drop)
}

/// Arms the relaunch, once, after the new app is in place.
pub fn arm_relaunch(target: RelaunchTarget) -> Result<(), String> {
    if target.executable_name.is_empty() || target.executable_name.contains('/') {
        return Err(format!("{:?} is not a program name to relaunch.", target.executable_name));
    }
    if !target.bundle_path.is_absolute() {
        return Err(format!("{} is not an absolute path to relaunch.", target.bundle_path.display()));
    }
    INSTALLED.set(target).map_err(|_| "A relaunch is already armed.".to_owned())
}

/// Whether [`arm_relaunch`] has succeeded in this process.
pub fn is_armed() -> bool {
    INSTALLED.get().is_some()
}

/// Ends this process and has the armed app opened again. `cleanup_before_exit` runs first (a
/// panic in it is caught), then every descriptor is made close-on-exec, then the helper is
/// started, then `exit(0)`. Only the first call does this; a second waits for the exit.
pub fn relaunch_once(cleanup_before_exit: impl FnOnce()) -> ! {
    if RELAUNCHING.swap(true, Ordering::SeqCst) {
        loop {
            std::thread::park();
        }
    }
    let swept = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        cleanup_before_exit();
        cf_process::close_all_on_exec()
    }));
    match swept {
        Ok(Ok(())) => {}
        Ok(Err(why)) => log(&format!("before the relaunch: {why}")),
        Err(_) => log("before the relaunch: the cleanup panicked"),
    }
    match INSTALLED.get() {
        Some(target) => {
            if let Err(why) = spawn_detached(target) {
                log(&format!(
                    "the relaunch helper could not be started ({why}); open {} again by hand",
                    target.bundle_path.display()
                ));
            }
        }
        None => log("no relaunch was armed; quitting without one"),
    }
    std::process::exit(0)
}

fn log(line: &str) {
    let _ = writeln!(std::io::stderr(), "consensflow4: updates: {line}");
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    fn target(bundle: &str) -> RelaunchTarget {
        RelaunchTarget {
            bundle_path: PathBuf::from(bundle),
            executable_name: "cf-desktop".to_owned(),
            old_pid: 4242,
            cf_home: Some(PathBuf::from("/tmp/home with space")),
            cf_socket: None,
            direct_smoke_relaunch: false,
        }
    }

    const EVIL: &str = "/Applications/It's \"$(evil)\" `x` $HOME.app";

    #[test]
    fn the_script_opens_through_launch_services_without_a_new_instance() {
        let script = build_relaunch_script(&target("/Applications/ConsensFlow 4.app"));
        assert!(script.contains("/usr/bin/open \"$@\""));
        assert!(!script.contains("open -n"));
        for line in script.lines().filter(|line| line.contains("/usr/bin/open ")) {
            assert!(!line.contains(" -n") && !line.contains("--new"), "{line}");
        }
        assert!(script.contains("set -- \"$bundle\""));
        assert!(script.contains("bundle=$1\nexe=$2\nold=$3\n"));
        assert!(script.contains("kill -0 \"$old\""));
        assert!(script.contains("-ge 150"));
        assert!(script.contains("/bin/sleep 0.1"));
        assert!(script.contains("for pause in 0 0.5 1 2; do"));
        assert!(script.contains("/bin/sleep \"$pause\""));
        assert!(script.contains("/usr/bin/logger -t consensflow4-updater"));
        assert!(script.contains("--env \"CONSENSFLOW4_HOME=$CONSENSFLOW4_HOME\""));
        assert!(script.contains("--env \"CF4_SOCKET=$CF4_SOCKET\""));
        // The fallback starts the program itself.
        assert!(script.contains("\"$exe\" </dev/null >/dev/null 2>&1 &"));
    }

    #[test]
    fn no_path_is_written_into_the_script() {
        let plain = build_relaunch_script(&target("/Applications/ConsensFlow 4.app"));
        let evil = build_relaunch_script(&target(EVIL));
        assert_eq!(plain, evil, "the script does not depend on the paths");
        for part in ["It's", "$(evil)", "`x`", "ConsensFlow 4.app", "home with space", "4242"] {
            assert!(!evil.contains(part), "{part:?} was written into the script");
        }
    }

    #[test]
    fn the_paths_go_as_positional_arguments_and_the_home_as_environment() {
        let mut t = target(EVIL);
        t.cf_socket = Some(PathBuf::from("/tmp/s o.sock"));
        let command = helper_command(&t);
        assert_eq!(command.get_program(), "/bin/sh");
        let args: Vec<_> = command.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(args[0], "-c");
        assert_eq!(args[2], "cf4-relaunch");
        assert_eq!(args[3], EVIL);
        assert_eq!(args[4], format!("{EVIL}/Contents/MacOS/cf-desktop"));
        assert_eq!(args[5], "4242");
        assert_eq!(args.len(), 6);
        let envs: Vec<_> = command.get_envs().collect();
        assert!(envs.contains(&(
            std::ffi::OsStr::new("CONSENSFLOW4_HOME"),
            Some(std::ffi::OsStr::new("/tmp/home with space"))
        )));
        assert!(envs.contains(&(std::ffi::OsStr::new("CF4_SOCKET"), Some(std::ffi::OsStr::new("/tmp/s o.sock")))));

        t.cf_home = None;
        t.cf_socket = None;
        let command = helper_command(&t);
        let envs: Vec<_> = command.get_envs().collect();
        assert!(envs.contains(&(std::ffi::OsStr::new("CONSENSFLOW4_HOME"), None)), "an inherited one is removed");
        assert!(envs.contains(&(std::ffi::OsStr::new("CF4_SOCKET"), None)));
    }

    #[test]
    fn the_direct_smoke_relaunch_is_honoured_only_in_test_door_builds() {
        let mut t = target("/tmp/Smoke.app");
        t.direct_smoke_relaunch = true;
        let script = build_relaunch_script(&t);
        if cfg!(feature = "test-door") {
            assert!(t.direct());
            assert!(!script.contains("/usr/bin/open"));
            assert!(script.contains("\"$exe\" </dev/null >/dev/null 2>&1 &"));
            assert!(script.contains("kill -0 \"$old\""));
        } else {
            assert!(!t.direct());
            assert!(script.contains("/usr/bin/open \"$@\""));
        }
    }

    /// The script itself, run by `/bin/sh` with a hostile bundle path. Only `/usr/bin/open` is
    /// swapped for a recorder (and `logger` for `true`): it waits for the old process, hands
    /// the path to `open` untouched, and forwards the home folder with `--env`.
    #[test]
    fn the_script_runs_with_a_hostile_path_and_waits_for_the_old_process() {
        let dir = std::env::temp_dir().join(format!("cf4-relaunch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let record = dir.join("open-args");
        let recorder = dir.join("fake-open");
        std::fs::write(
            &recorder,
            format!("#!/bin/sh\nfor a in \"$@\"; do printf '%s\\n' \"$a\"; done > '{}'\n", record.display()),
        )
        .unwrap();
        std::fs::set_permissions(&recorder, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let script = build_relaunch_script(&target(EVIL))
            .replace("/usr/bin/open", &recorder.to_string_lossy())
            .replace("/usr/bin/logger", "true");

        let mut old = Command::new("/bin/sleep").arg("0.4").spawn().unwrap();
        let started = Instant::now();
        let status = Command::new("/bin/sh")
            .arg("-c")
            .arg(&script)
            .arg("cf4-relaunch")
            .arg(EVIL)
            .arg(format!("{EVIL}/Contents/MacOS/cf-desktop"))
            .arg(old.id().to_string())
            .env("CONSENSFLOW4_HOME", "/tmp/home with space")
            .env_remove("CF4_SOCKET")
            .status()
            .unwrap();
        let _ = old.wait();
        assert!(status.success());
        assert!(started.elapsed() >= Duration::from_millis(300), "it waited for the old process");
        let args = std::fs::read_to_string(&record).unwrap();
        assert_eq!(args, format!("--env\nCONSENSFLOW4_HOME=/tmp/home with space\n{EVIL}\n"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn arming_refuses_a_bad_target() {
        let mut t = target("/Applications/ConsensFlow 4.app");
        t.executable_name = "../evil".to_owned();
        assert!(arm_relaunch(t).is_err());
        let mut t = target("relative/ConsensFlow 4.app");
        t.executable_name = "cf-desktop".to_owned();
        assert!(arm_relaunch(t).is_err());
        assert!(!is_armed());
    }
}
