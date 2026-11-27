use std::io::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use cf_base::env::Env;
use cf_host::{BoardConfig, HostServer};

/// Says why the host is not starting, and ends.
fn refuse(why: impl std::fmt::Display) -> ExitCode {
    let _ = writeln!(std::io::stderr(), "cf-host: {why}");
    ExitCode::FAILURE
}

#[tokio::main]
async fn main() -> ExitCode {
    // The one read of the environment; everything below is handed what it needs.
    let env = Env::from_process();

    let mut args = std::env::args().skip(1);
    let mut socket_path: Option<PathBuf> = None;
    let mut cf4: Option<PathBuf> = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--socket" => socket_path = args.next().map(PathBuf::from),
            "--cf4" => cf4 = args.next().map(PathBuf::from),
            _ => {}
        }
    }
    // No folder is made up: without a known home, the host does not start.
    let Some(home) = env.cf_home() else {
        return refuse("no home folder is known (HOME or CONSENSFLOW4_HOME)");
    };
    let path = socket_path.unwrap_or_else(|| home.join("host.sock"));
    // The `cf4` command the agents run sits beside this program unless another is named.
    let Some(cf4) = cf4.or_else(|| {
        let beside = std::env::current_exe().ok()?.parent()?.join("cf4");
        beside.is_file().then_some(beside)
    }) else {
        return refuse("the cf4 command is not beside this program; name it with --cf4 <path>");
    };

    let server = HostServer::new(path).with_board(BoardConfig {
        ledger_path: home.join("board.sqlite3"),
        copies_root: home.join("copies"),
        launches_root: home.join("launches"),
        cf4,
        env,
        harnesses: vec![Arc::new(cf_harness::Pi)],
    });
    match server.run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => refuse(why),
    }
}
