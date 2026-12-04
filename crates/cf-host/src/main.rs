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
    // On Windows, which ConPTY its terminals use: Windows' own drops the answer to the status
    // question of Claude Code, Muse Code and agy (`cf_panes::conpty`).
    if let Some(line) = cf_panes::conpty::said() {
        let _ = writeln!(std::io::stderr(), "cf-host: {line}");
    }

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
    let _ = cf_host::log::init(&home, env.text("CF4_LOG"));
    let incarnation = uuid::Uuid::new_v4();
    let path = socket_path.unwrap_or_else(|| home.join("host.sock"));
    tracing::info!(
        %incarnation,
        version = env!("CARGO_PKG_VERSION"),
        pid = std::process::id(),
        os = std::env::consts::OS,
        arch = std::env::consts::ARCH,
        socket = %path.display(),
        "cf-host starting"
    );
    // The `cf4` command the agents run sits beside this program unless another is named.
    let Some(cf4) = cf4.or_else(|| {
        let beside = std::env::current_exe().ok()?.parent()?.join(format!("cf4{}", std::env::consts::EXE_SUFFIX));
        beside.is_file().then_some(beside)
    }) else {
        return refuse("the cf4 command is not beside this program; name it with --cf4 <path>");
    };

    let server = HostServer::new(path).with_board(BoardConfig {
        ledger_path: home.join("board.sqlite3"),
        launches_root: home.join("launches"),
        cf4,
        env,
        harnesses: cf_harness::all(),
        // What a team member's earlier terminal left running, after a host was killed or
        // the harness ended by itself, is ended at its next start if it was written down
        // while that terminal lived, and the agent is told so with its first read (the
        // owner's yes of 2026-11-30): `see_to_what_was_left`.
        leftovers: cf_host::Leftovers::End,
        #[cfg(any(test, feature = "fault-inject"))]
        crash_at: None,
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
        Ok(()) => {
            tracing::info!(%incarnation, "cf-host stopped cleanly");
            ExitCode::SUCCESS
        }
        Err(why) => {
            tracing::error!(%incarnation, error = %why, "cf-host exited with error");
            refuse(why)
        }
    }
}
