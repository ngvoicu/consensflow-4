use std::io::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;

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
        harnesses: cf_harness::all(),
        // What a seat's earlier terminal left running in the seat's own copy is ended at
        // the seat's next start, when no host itself ended that terminal (the host was
        // killed, or the harness ended by itself): `see_to_what_was_left`. Turned on once
        // a member who did not write it had looked a fifth time and found nothing that
        // blocks (T-65), and it had been seen with real Codex and Devin
        // (proofs/CF4-17/come-back.md). One exception is named there for the owner: a
        // server started inside a seat's own copy goes with the seat's leftovers.
        leftovers: cf_host::Leftovers::End,
    });
    // Asked to end (Ctrl-C, or a polite signal), the host closes every pane, and everything
    // the panes' programs started, before it goes.
    let stop = server.shutdown_handle();
    tokio::spawn(async move {
        let interrupted = tokio::signal::ctrl_c();
        #[cfg(unix)]
        {
            use tokio::signal::unix::{signal, SignalKind};
            if let Ok(mut asked) = signal(SignalKind::terminate()) {
                tokio::select! {
                    _ = interrupted => {}
                    _ = asked.recv() => {}
                }
                let _ = stop.send(true);
                return;
            }
        }
        let _ = interrupted.await;
        let _ = stop.send(true);
    });
    match server.run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => refuse(why),
    }
}
