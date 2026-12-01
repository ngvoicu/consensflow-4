//! `cf-conpty --into <folder> --cache <folder> [--seed <file>]`: puts Microsoft's console host
//! (`conpty.dll`, `OpenConsole.exe`) and its licence into a folder, from the pinned package
//! (`cf_conpty::PINNED`), checked against its SHA-256 before anything in it is used. The
//! package is taken from the cache; when the cache lacks it, from `--seed` if that is the
//! pinned package (ConsensFlow 3's own checked copy, on a machine that has one), and otherwise
//! from nuget.org with `curl`.

use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use cf_conpty::{prepare, Sources, PINNED};
use cf_process::Program;

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let (mut into, mut cache, mut seed): (Option<PathBuf>, Option<PathBuf>, Option<PathBuf>) = (None, None, None);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--into" => into = args.next().map(PathBuf::from),
            "--cache" => cache = args.next().map(PathBuf::from),
            "--seed" => seed = args.next().map(PathBuf::from),
            _ => {}
        }
    }
    let (Some(into), Some(cache)) = (into, cache) else {
        let _ = writeln!(io::stderr(), "usage: cf-conpty --into <folder> --cache <folder> [--seed <file>]");
        return ExitCode::from(2);
    };
    let mut fetch = |url: &str, to: &Path| -> Result<(), String> {
        let done = Program::new("curl")
            .args(["-fsSL", "--max-time", "120", "-o"])
            .arg(to)
            .arg(url)
            .output()
            .map_err(|why| format!("curl could not be run: {why}"))?;
        if done.success() {
            Ok(())
        } else {
            Err(format!("curl ended without the file: {}", String::from_utf8_lossy(&done.stderr).trim()))
        }
    };
    let mut sources = Sources { seed: seed.as_deref(), fetch: &mut fetch };
    let mut out = io::stdout().lock();
    match prepare(&PINNED, &cache, &into, &mut sources, &mut out) {
        Ok(()) => {
            let _ = writeln!(
                out,
                "conpty: Microsoft.Windows.Console.ConPTY {}, SHA-256 {}",
                PINNED.version, PINNED.sha256
            );
            ExitCode::SUCCESS
        }
        Err(why) => {
            let _ = writeln!(io::stderr(), "cf-conpty: {why}");
            ExitCode::FAILURE
        }
    }
}
