//! Which ConPTY a pane's terminal is on Windows.
//!
//! Claude Code, Muse Code and `agy` ask their terminal whether it takes status reports (`ESC ]
//! 7501 ; ?`), with the terminal's own description (DA1, `ESC [ c`) asked just after it, and
//! report their status only when the answer to the first comes before the answer to the second.
//! The pane answers both, in that order. Windows' own ConPTY (the console host that ships with
//! the system, `conhost.exe` 10.0.26100 on Windows 11 25H2) cannot carry that: it answers DA1
//! itself, at once, and drops the pane's answer to the status question from the program's
//! input. A newer ConPTY, Microsoft's `conpty.dll` with its `OpenConsole.exe`, passes both
//! questions to the pane and both answers back, in order.
//!
//! portable-pty uses a `conpty.dll` found beside the running program (Windows looks there
//! first), and the system's own otherwise. So ConsensFlow's host is shipped with the two files
//! beside it. [`beside_this_program`] says whether they are there.

use std::path::PathBuf;

/// The newer ConPTY beside the running program, when both its files are there: the folder.
pub fn beside_this_program() -> Option<PathBuf> {
    let folder = std::env::current_exe().ok()?.parent()?.to_path_buf();
    (folder.join("conpty.dll").is_file() && folder.join("OpenConsole.exe").is_file()).then_some(folder)
}

/// What the host says of the ConPTY its terminals use, on Windows; nothing elsewhere.
pub fn said() -> Option<String> {
    if !cfg!(windows) {
        return None;
    }
    Some(match beside_this_program() {
        Some(folder) => format!(
            "terminals use the ConPTY beside this program ({}): every harness's status question is answered",
            folder.display()
        ),
        None => "terminals use Windows' own ConPTY, which drops the answer to a harness's status question: \
                 Claude Code, Muse Code and agy will report no status. Put Microsoft's conpty.dll and \
                 OpenConsole.exe beside this program"
            .to_owned(),
    })
}

#[cfg(all(test, windows))]
mod windows_tests {
    use std::io::{Read, Write};
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use crate::{PaneConfig, PaneHandle};

    /// Set in the program the test starts in a pane: where it writes what it heard.
    const HEARD_INTO: &str = "CF4_TEST_STATUS_QUESTION_HEARD_INTO";

    fn waited_for(file: &Path, secs: u64) -> Option<Vec<u8>> {
        let deadline = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < deadline {
            if let Ok(bytes) = std::fs::read(file) {
                return Some(bytes);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        None
    }

    fn scratch(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("cf4-conpty-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        // One that could not be made shows as the test's own failure to find what was written.
        let _ = std::fs::create_dir_all(&folder);
        folder
    }

    /// Not a test of its own: the program a test starts in a pane. It does what Claude Code
    /// does at its start: asks for status reports and for the terminal's description in one
    /// write, reads its input as keys come for two and a half seconds, and writes down what
    /// it heard. Started any other way, it does nothing.
    #[test]
    fn asker_in_a_pane() {
        use windows_sys::Win32::System::Console::{
            GetConsoleMode, GetStdHandle, SetConsoleMode, ENABLE_ECHO_INPUT, ENABLE_LINE_INPUT, ENABLE_PROCESSED_INPUT,
            ENABLE_VIRTUAL_TERMINAL_INPUT, ENABLE_VIRTUAL_TERMINAL_PROCESSING, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
        };
        let Some(into) = cf_base::env::Env::from_process().path(HEARD_INTO) else { return };
        // Keys as they come, as sequences: what a program that takes raw input asks for.
        unsafe {
            let input = GetStdHandle(STD_INPUT_HANDLE);
            let mut mode = 0;
            GetConsoleMode(input, &mut mode);
            SetConsoleMode(
                input,
                (mode | ENABLE_VIRTUAL_TERMINAL_INPUT)
                    & !(ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT | ENABLE_PROCESSED_INPUT),
            );
            let output = GetStdHandle(STD_OUTPUT_HANDLE);
            let mut mode = 0;
            GetConsoleMode(output, &mut mode);
            SetConsoleMode(output, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING);
        }
        let heard = Arc::new(Mutex::new(Vec::new()));
        let keep = Arc::clone(&heard);
        std::thread::spawn(move || {
            let mut stdin = std::io::stdin();
            let mut buf = [0u8; 256];
            while let Ok(n) = stdin.read(&mut buf) {
                if n == 0 {
                    break;
                }
                keep.lock().unwrap().extend_from_slice(&buf[..n]);
            }
        });
        let mut out = std::io::stdout();
        out.write_all(b"\x1b]7501;?\x1b\\\x1b[c").unwrap();
        out.flush().unwrap();
        std::thread::sleep(Duration::from_millis(2500));
        let bytes = heard.lock().unwrap().clone();
        let part = PathBuf::from(&into).with_extension("part");
        std::fs::write(&part, bytes).unwrap();
        std::fs::rename(part, into).unwrap();
        std::process::exit(0);
    }

    #[test]
    fn a_program_that_asks_for_status_reports_hears_the_answer_before_the_terminals_description() {
        let folder = scratch("asks");
        let heard = folder.join("heard.bin");
        let mut cfg = PaneConfig::new(std::env::current_exe().unwrap().to_string_lossy(), folder.to_string_lossy())
            .with_env(&cf_base::env::Env::from_process());
        cfg.args = ["--exact", "conpty::windows_tests::asker_in_a_pane", "--nocapture", "--test-threads=1"]
            .map(str::to_owned)
            .to_vec();
        cfg.env = vec![(HEARD_INTO.to_owned(), heard.to_string_lossy().into_owned())];
        let pane = PaneHandle::spawn(cfg).unwrap();
        let bytes = waited_for(&heard, 20);
        pane.kill();
        let bytes = bytes.expect("the program in the pane wrote nothing down");
        let shown = String::from_utf8_lossy(&bytes).replace('\x1b', "\\e");
        let answer = bytes.windows(9).position(|w| w == b"\x1b]7501;?:");
        let description = bytes.windows(3).position(|w| w == b"\x1b[?");
        assert!(
            matches!((answer, description), (Some(a), Some(d)) if a < d),
            "the program heard {shown:?}: the answer to its status question {}, before the terminal's description",
            if answer.is_some() { "came, but not" } else { "never came" }
        );
        assert!(super::beside_this_program().is_some(), "the answer came, without the ConPTY beside this program");
    }

    #[test]
    fn a_line_typed_into_a_pane_reaches_its_program() {
        // The board types its one line into Claude Code's, Muse Code's and agy's terminals.
        let folder = scratch("typed");
        let got = folder.join("got.txt");
        let mut cfg =
            PaneConfig::new("powershell.exe", folder.to_string_lossy()).with_env(&cf_base::env::Env::from_process());
        cfg.args = vec![
            "-NoProfile".to_owned(),
            "-Command".to_owned(),
            format!("$x = Read-Host; Set-Content -LiteralPath '{}' -Value $x", got.display()),
        ];
        let pane = PaneHandle::spawn(cfg).unwrap();
        std::thread::sleep(Duration::from_millis(1500));
        pane.write_input(b"read this line").unwrap();
        std::thread::sleep(Duration::from_millis(100));
        pane.write_input(b"\r").unwrap();
        let bytes = waited_for(&got, 15);
        pane.kill();
        let text = String::from_utf8_lossy(&bytes.expect("the line never reached the program")).trim().to_owned();
        assert_eq!(text, "read this line");
    }
}
