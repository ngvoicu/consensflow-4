//! What a Microsoft Store (MSIX) install of the window does when Windows ends it (`UPD-25`): for
//! a Store update of the package, or a restart of Windows.
//!
//! The Store closes a running package to update it through the Restart Manager, as Windows
//! closes every program when it restarts: each top-level window is sent `WM_QUERYENDSESSION`,
//! then `WM_ENDSESSION`, and a program that takes more than about five seconds is ended. The
//! local host runs inside the package and is ended with it. So, at the first of these messages,
//! the window saves the local host's open projects to `<cf_home>/app/resume-after-update.json`,
//! the marker an in-app update writes ([`super::handoff`], `UPD-18`), and the next window resumes
//! them once, each member in the conversation it had. Nothing is paused or stopped here: there
//! is no time for it, and Windows ends the host.
//!
//! Tao, Tauri's windowing, exits the process on its hidden window's `WM_ENDSESSION`, in no set
//! order with the main window's. The projects are therefore saved on `WM_QUERYENDSESSION`, which
//! Windows sends to every window before any `WM_ENDSESSION`, and taken back again when the end of
//! the session is cancelled (`WM_ENDSESSION` with `wParam` FALSE): a window that keeps running
//! resumes nothing.
//!
//! The window also asks Windows to start it again after an update or a restart of Windows
//! (`RegisterApplicationRestart`), never after a crash or a hang.
//!
//! Only a Store install does any of this. The NSIS installer starts the updated window by itself
//! (`/RELAUNCH`), and a portable copy is not one for Windows to start by itself.
#![cfg_attr(not(windows), allow(dead_code, reason = "used on Windows; tested everywhere"))]

use std::path::Path;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

use super::handoff::{resume_marker_path, save_resume_marker};
use super::install_kind::{InstallKind, PackageIdentity};

/// `RESTART_NO_CRASH` (`winbase.h`): not restarted after a crash.
pub const RESTART_NO_CRASH: u32 = 1;
/// `RESTART_NO_HANG` (`winbase.h`): not restarted after a hang.
pub const RESTART_NO_HANG: u32 = 2;
/// What the window registers with: restarted after an update or a restart of Windows only.
pub const RESTART_FLAGS: u32 = RESTART_NO_CRASH | RESTART_NO_HANG;
/// `WM_QUERYENDSESSION` (`winuser.h`).
pub const WM_QUERYENDSESSION: u32 = 0x0011;
/// `WM_ENDSESSION` (`winuser.h`).
pub const WM_ENDSESSION: u32 = 0x0016;
/// How long the window waits for the local host to say which projects are open: well inside the
/// five seconds Windows gives a program before it calls it hung and ends it.
pub const SAVE_BUDGET: Duration = Duration::from_millis(2500);

#[cfg(windows)]
const _: () = {
    assert!(RESTART_NO_CRASH == windows_sys::Win32::System::Recovery::RESTART_NO_CRASH);
    assert!(RESTART_NO_HANG == windows_sys::Win32::System::Recovery::RESTART_NO_HANG);
    assert!(WM_QUERYENDSESSION == windows_sys::Win32::UI::WindowsAndMessaging::WM_QUERYENDSESSION);
    assert!(WM_ENDSESSION == windows_sys::Win32::UI::WindowsAndMessaging::WM_ENDSESSION);
};

/// Whether the window takes part: a Store install, or any process that holds a package identity
/// (a packaged test build is classified as a development one, and is ended the same way).
pub fn wanted(kind: &InstallKind, package: &PackageIdentity) -> bool {
    kind.is_msix_store() || matches!(package, PackageIdentity::Packaged { .. })
}

/// What a window message says of the end of the session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionMessage {
    /// `WM_QUERYENDSESSION`: Windows is about to end the window.
    Ending,
    /// `WM_ENDSESSION`, `wParam` TRUE: Windows ends the window now.
    Ended,
    /// `WM_ENDSESSION`, `wParam` FALSE: the end was cancelled, the window keeps running.
    Cancelled,
    /// Anything else.
    Other,
}

/// What the message `msg` with `wparam` says of the end of the session.
pub fn session_message(msg: u32, wparam: usize) -> SessionMessage {
    match msg {
        WM_QUERYENDSESSION => SessionMessage::Ending,
        WM_ENDSESSION if wparam != 0 => SessionMessage::Ended,
        WM_ENDSESSION => SessionMessage::Cancelled,
        _ => SessionMessage::Other,
    }
}

const NOT_SAVED: u8 = 0;
/// The marker was written for this end of the session: a cancel takes it back.
const SAVED_MARKER: u8 = 1;
/// Asked already, and nothing written: no project was open, or the host did not answer.
const SAVED_NOTHING: u8 = 2;

/// The window's part in one end of the session: saved once, taken back on a cancel.
#[derive(Debug, Default)]
pub struct SessionEnd {
    state: AtomicU8,
}

impl SessionEnd {
    /// Acts on `message`: on the first `Ending` or `Ended`, asks `open_projects` (bounded by its
    /// caller) and saves what it lists; on `Cancelled`, removes what was saved. Answers the line
    /// the window logs, if any.
    pub fn on_message(
        &self,
        message: SessionMessage,
        cf_home: &Path,
        open_projects: impl FnOnce() -> Result<Vec<String>, String>,
    ) -> Option<String> {
        match message {
            SessionMessage::Other => None,
            SessionMessage::Ending | SessionMessage::Ended => {
                if self.state.load(Ordering::SeqCst) != NOT_SAVED {
                    return None;
                }
                let (state, said) = save_for_restart(cf_home, open_projects());
                self.state.store(state, Ordering::SeqCst);
                Some(said)
            }
            SessionMessage::Cancelled => match self.state.swap(NOT_SAVED, Ordering::SeqCst) {
                SAVED_MARKER => Some(match save_resume_marker(cf_home, &[]) {
                    Ok(()) => "Windows kept the window running: the projects saved to resume were let go".to_owned(),
                    Err(why) => {
                        format!("Windows kept the window running, but the projects saved to resume stay: {why}")
                    }
                }),
                _ => None,
            },
        }
    }
}

/// Saves the projects `listed` to be resumed by the next window. A marker left from before stays
/// when nothing is open or the host did not answer: it is resumed as it would have been.
fn save_for_restart(cf_home: &Path, listed: Result<Vec<String>, String>) -> (u8, String) {
    match listed {
        Ok(open) if open.is_empty() => {
            (SAVED_NOTHING, "Windows is ending the window; no project is open on the local host".to_owned())
        }
        Ok(open) => match save_resume_marker(cf_home, &open) {
            Ok(()) => (
                SAVED_MARKER,
                format!(
                    "Windows is ending the window; the next window resumes {} ({}), saved in {}",
                    open.join(", "),
                    open.len(),
                    resume_marker_path(cf_home).display()
                ),
            ),
            Err(why) => {
                (SAVED_NOTHING, format!("Windows is ending the window; the open projects were not saved: {why}"))
            }
        },
        Err(why) => (
            SAVED_NOTHING,
            format!("Windows is ending the window; the local host did not say which projects are open: {why}"),
        ),
    }
}

/// Registers the window to be restarted and watches the main window `hwnd` for the end of the
/// session (`None`: restarted only). `open_projects` is called on the window's own thread and
/// must answer within [`SAVE_BUDGET`]. Answers what could not be done: nothing of it is fatal.
#[cfg(windows)]
pub fn activate(
    hwnd: Option<windows_sys::Win32::Foundation::HWND>,
    cf_home: std::path::PathBuf,
    open_projects: OpenProjects,
) -> Vec<String> {
    let mut failed = Vec::new();
    if let Err(why) = win::register_restart() {
        failed.push(why);
    }
    match hwnd {
        Some(hwnd) => {
            if let Err(why) = win::watch_session_end(hwnd, cf_home, open_projects) {
                failed.push(why);
            }
        }
        None => failed.push("the main window was not found: open projects are not saved when Windows ends it".into()),
    }
    failed
}

/// Lists the local host's open projects, within [`SAVE_BUDGET`].
#[cfg(windows)]
pub type OpenProjects = Box<dyn Fn() -> Result<Vec<String>, String> + Send + Sync>;

#[cfg(windows)]
mod win {
    use std::io::Write as _;
    use std::path::PathBuf;
    use std::sync::OnceLock;

    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, S_OK, WPARAM};
    use windows_sys::Win32::System::Recovery::RegisterApplicationRestart;
    use windows_sys::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};

    use super::{session_message, OpenProjects, SessionEnd, SessionMessage, RESTART_FLAGS, WM_QUERYENDSESSION};

    /// The subclass's own number on the main window (`"CF4U"`).
    const SUBCLASS_ID: usize = 0x4346_3455;

    struct Watched {
        cf_home: PathBuf,
        end: SessionEnd,
        open_projects: OpenProjects,
    }

    static WATCHED: OnceLock<Watched> = OnceLock::new();

    fn log(line: &str) {
        let _ = writeln!(std::io::stderr(), "consensflow4: updates: {line}");
    }

    pub(super) fn register_restart() -> Result<(), String> {
        // SAFETY: no command line (a null PCWSTR: restarted without arguments) and plain flags.
        let status = unsafe { RegisterApplicationRestart(std::ptr::null(), RESTART_FLAGS) };
        if status == S_OK {
            Ok(())
        } else {
            Err(format!(
                "Windows will not restart the window after an update: RegisterApplicationRestart said {status:#010x}"
            ))
        }
    }

    pub(super) fn watch_session_end(hwnd: HWND, cf_home: PathBuf, open_projects: OpenProjects) -> Result<(), String> {
        WATCHED
            .set(Watched { cf_home, end: SessionEnd::default(), open_projects })
            .map_err(|_| "the end of the session is watched already".to_owned())?;
        // SAFETY: `hwnd` is the main window, created by and called on this (the main) thread;
        // `session_end_proc` lives as long as the program.
        let done = unsafe { SetWindowSubclass(hwnd, Some(session_end_proc), SUBCLASS_ID, 0) };
        if done == 0 {
            return Err("the main window could not be watched (SetWindowSubclass): open projects are not saved \
                        when Windows ends it"
                .to_owned());
        }
        Ok(())
    }

    /// The main window's messages, seen before Tao's: the end of the session is acted on, and
    /// every message is passed on.
    unsafe extern "system" fn session_end_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _id: usize,
        _data: usize,
    ) -> LRESULT {
        let message = session_message(msg, wparam);
        if message != SessionMessage::Other {
            if let Some(watched) = WATCHED.get() {
                // Nothing may unwind into Windows.
                let said = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    watched.end.on_message(message, &watched.cf_home, || (watched.open_projects)())
                }));
                match said {
                    Ok(Some(line)) => log(&line),
                    Ok(None) => {}
                    Err(_) => log("saving the open projects for Windows' end of the window panicked"),
                }
            }
        }
        // SAFETY: the arguments Windows passed to this subclass, passed on unchanged.
        let answer = unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
        if msg == WM_QUERYENDSESSION {
            // The window may be ended: what it has to keep is saved.
            1
        } else {
            answer
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::cell::Cell;
    use std::path::PathBuf;

    use super::super::handoff::take_resume_marker;
    use super::*;

    fn scratch_home(test: &str) -> PathBuf {
        let home = std::env::temp_dir().join(format!("cf4-winlife-{}-{test}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        home
    }

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn the_window_is_restarted_after_an_update_or_a_reboot_but_never_after_a_crash_or_a_hang() {
        assert_eq!(RESTART_NO_CRASH, 1);
        assert_eq!(RESTART_NO_HANG, 2);
        assert_eq!(RESTART_FLAGS, 3);
        // Neither RESTART_NO_PATCH (4) nor RESTART_NO_REBOOT (8): an update and a restart of
        // Windows are what the window is restarted for.
        assert_eq!(RESTART_FLAGS & (4 | 8), 0);
        assert!(SAVE_BUDGET < Duration::from_secs(5));
    }

    #[test]
    fn only_a_store_install_or_a_packaged_process_takes_part() {
        let packaged = PackageIdentity::Packaged { full_name: Some("ConsensFlow4_4.0.412.0_x64__abc".into()) };
        let store = InstallKind::WinMsixStore { package_full_name: None };
        assert!(wanted(&store, &PackageIdentity::Unpackaged));
        assert!(wanted(&store, &packaged));
        // A packaged test-door or debug build is classified as a development one.
        assert!(wanted(&InstallKind::DevOrCandidate { reason: "a test-door build".into() }, &packaged));
        for kind in [
            InstallKind::WinNsisInstalled { install_dir: PathBuf::from(r"C:\Users\a\AppData\Local\ConsensFlow4") },
            InstallKind::WinPortableZip { app_dir: PathBuf::from(r"C:\t\ConsensFlow4") },
            InstallKind::WinPortableExe { extract_dir: PathBuf::from(r"C:\t\x"), launcher_exe: None },
            InstallKind::DevOrCandidate { reason: "a debug build".into() },
            InstallKind::MacAppWritable { bundle_path: PathBuf::from("/Applications/ConsensFlow 4.app") },
        ] {
            assert!(!wanted(&kind, &PackageIdentity::Unpackaged), "{kind:?}");
        }
    }

    #[test]
    fn the_end_of_the_session_is_read_from_the_message_and_its_wparam() {
        assert_eq!(session_message(WM_QUERYENDSESSION, 0), SessionMessage::Ending);
        assert_eq!(session_message(WM_QUERYENDSESSION, 1), SessionMessage::Ending);
        assert_eq!(session_message(WM_ENDSESSION, 1), SessionMessage::Ended);
        assert_eq!(session_message(WM_ENDSESSION, 0), SessionMessage::Cancelled);
        assert_eq!(session_message(0x0010, 1), SessionMessage::Other, "WM_CLOSE");
        assert_eq!(session_message(0x0002, 0), SessionMessage::Other, "WM_DESTROY");
    }

    #[test]
    fn the_open_projects_are_saved_once_and_taken_back_when_the_end_is_cancelled() {
        let home = scratch_home("once");
        let end = SessionEnd::default();
        let asked = Cell::new(0);
        let open = || {
            asked.set(asked.get() + 1);
            Ok(strings(&["alpha", "beta"]))
        };
        let said = end.on_message(SessionMessage::Ending, &home, open).unwrap();
        assert!(said.contains("resumes alpha, beta (2)"), "{said}");
        assert!(resume_marker_path(&home).exists());
        // WM_ENDSESSION, and a second window's WM_QUERYENDSESSION: not asked again.
        assert_eq!(end.on_message(SessionMessage::Ended, &home, open), None);
        assert_eq!(end.on_message(SessionMessage::Ending, &home, open), None);
        assert_eq!(end.on_message(SessionMessage::Other, &home, open), None);
        assert_eq!(asked.get(), 1);

        // Cancelled: the window keeps running, and resumes nothing.
        let said = end.on_message(SessionMessage::Cancelled, &home, open).unwrap();
        assert!(said.contains("let go"), "{said}");
        assert!(!resume_marker_path(&home).exists());
        assert_eq!(end.on_message(SessionMessage::Cancelled, &home, open), None);

        // The next end of the session asks again; a WM_ENDSESSION alone saves too.
        assert!(end.on_message(SessionMessage::Ended, &home, || Ok(strings(&["gamma"]))).is_some());
        assert_eq!(take_resume_marker(&home).unwrap(), Some(strings(&["gamma"])));
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn nothing_open_or_no_answer_writes_nothing_and_leaves_a_marker_from_before() {
        let home = scratch_home("nothing");
        let end = SessionEnd::default();
        let said = end.on_message(SessionMessage::Ending, &home, || Ok(Vec::new())).unwrap();
        assert!(said.contains("no project is open"), "{said}");
        assert!(!resume_marker_path(&home).exists());
        // A cancel takes back only what this end of the session wrote.
        save_resume_marker(&home, &strings(&["earlier"])).unwrap();
        assert_eq!(end.on_message(SessionMessage::Cancelled, &home, || unreachable!()), None);
        assert!(resume_marker_path(&home).exists());

        let said = end.on_message(SessionMessage::Ending, &home, || Err("no answer within 2.5s".into())).unwrap();
        assert!(said.contains("did not say which projects are open: no answer within 2.5s"), "{said}");
        assert_eq!(end.on_message(SessionMessage::Ended, &home, || unreachable!()), None);
        assert_eq!(end.on_message(SessionMessage::Cancelled, &home, || unreachable!()), None);
        assert_eq!(take_resume_marker(&home).unwrap(), Some(strings(&["earlier"])));
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn saving_is_fast_enough_for_windows() {
        let home = scratch_home("fast");
        let many: Vec<String> = (0..200).map(|i| format!("project-{i}")).collect();
        let started = std::time::Instant::now();
        let end = SessionEnd::default();
        assert!(end.on_message(SessionMessage::Ending, &home, || Ok(many.clone())).is_some());
        assert!(started.elapsed() < Duration::from_secs(1), "{:?}", started.elapsed());
        assert_eq!(take_resume_marker(&home).unwrap(), Some(many));
        std::fs::remove_dir_all(&home).unwrap();
    }
}
