//! How a pane learns that its program has ended.
//!
//! The thread that reads a terminal reads until the terminal ends, and then waits for its
//! program's end and code. On Unix the terminal ends with its program. On Windows it does not:
//! ConPTY keeps its output open until the pseudoconsole itself is closed, whatever became of
//! the program. There the program is waited for by a thread of its own, which closes the
//! pseudoconsole when the program has ended, and so ends the reading.

use std::sync::{Arc, Mutex};

use portable_pty::{Child, MasterPty};

/// The pane's side of its terminal, shared with whoever resizes it.
pub(crate) type Master = Arc<Mutex<Box<dyn MasterPty + Send>>>;

/// Gives the program's exit code once the terminal has ended; `None` when it is not known.
pub(crate) type ProgramEnded = Box<dyn FnOnce() -> Option<i32> + Send>;

fn code(status: &portable_pty::ExitStatus) -> i32 {
    i32::try_from(status.exit_code()).unwrap_or(1)
}

#[cfg(not(windows))]
pub(crate) fn program_end(mut child: Box<dyn Child + Send + Sync>, _master: &Master) -> ProgramEnded {
    Box::new(move || child.wait().ok().map(|status| code(&status)))
}

#[cfg(windows)]
pub(crate) fn program_end(mut child: Box<dyn Child + Send + Sync>, master: &Master) -> ProgramEnded {
    let master = Arc::clone(master);
    let waiter = std::thread::Builder::new().name("cf-pty-wait".to_owned()).spawn(move || {
        let ended = child.wait().ok().map(|status| code(&status));
        // The pseudoconsole is closed with the last of the pane's own hold on it: the
        // output ends, and the reading with it.
        if let Ok(mut held) = master.lock() {
            *held = Box::new(Closed);
        }
        ended
    });
    match waiter {
        Ok(waiter) => Box::new(move || waiter.join().ok().flatten()),
        // No thread for it: the end is not seen, as before.
        Err(_) => Box::new(|| None),
    }
}

/// What stands for a terminal whose pseudoconsole has been closed. Nothing more is read from
/// it or written to it; a new size is taken and does nothing.
#[cfg(windows)]
struct Closed;

#[cfg(windows)]
impl MasterPty for Closed {
    fn resize(&self, _size: portable_pty::PtySize) -> anyhow::Result<()> {
        Ok(())
    }

    fn get_size(&self) -> anyhow::Result<portable_pty::PtySize> {
        Ok(portable_pty::PtySize::default())
    }

    fn try_clone_reader(&self) -> anyhow::Result<Box<dyn std::io::Read + Send>> {
        Err(anyhow::anyhow!("the terminal is closed"))
    }

    fn take_writer(&self) -> anyhow::Result<Box<dyn std::io::Write + Send>> {
        Err(anyhow::anyhow!("the terminal is closed"))
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use std::time::{Duration, Instant};

    use crate::{PaneConfig, PaneEvent, PaneHandle};

    fn ended_within(pane: &PaneHandle, secs: u64) -> Option<Option<i32>> {
        let mut rx = pane.subscribe();
        let deadline = Instant::now() + Duration::from_secs(secs);
        loop {
            if !pane.snapshot().alive {
                return Some(pane.snapshot().exit_code);
            }
            match rx.try_recv() {
                Ok(PaneEvent::Exited { exit_code, .. }) => return Some(exit_code),
                Ok(_) => continue,
                Err(_) => {}
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn here() -> String {
        std::env::temp_dir().to_string_lossy().into_owned()
    }

    #[test]
    fn a_program_that_ends_by_itself_is_seen_to_end_with_its_code() {
        let mut cfg = PaneConfig::new("cmd.exe", here()).with_env(&cf_base::env::Env::from_process());
        cfg.args = vec!["/c".to_owned(), "exit 3".to_owned()];
        let pane = PaneHandle::spawn(cfg).unwrap();
        let ended = ended_within(&pane, 10);
        pane.kill();
        assert_eq!(ended, Some(Some(3)), "the pane did not see its program end");
    }

    #[test]
    fn a_closed_pane_is_seen_to_end() {
        let mut cfg = PaneConfig::new("cmd.exe", here()).with_env(&cf_base::env::Env::from_process());
        cfg.args = vec!["/c".to_owned(), "ping -n 30 127.0.0.1 > nul".to_owned()];
        let pane = PaneHandle::spawn(cfg).unwrap();
        std::thread::sleep(Duration::from_millis(500));
        assert!(pane.snapshot().alive);
        pane.kill();
        assert!(ended_within(&pane, 10).is_some(), "the closed pane was never seen to end");
    }
}
