use std::path::PathBuf;
use std::process::ExitCode;

use cf_base::env::Env;
use cf_host::HostServer;

#[tokio::main]
async fn main() -> ExitCode {
    // The one read of the environment; everything below is handed what it needs.
    let env = Env::from_process();

    let mut args = std::env::args().skip(1);
    let mut socket_path: Option<PathBuf> = None;
    while let Some(arg) = args.next() {
        if arg == "--socket" {
            socket_path = args.next().map(PathBuf::from);
        }
    }
    // No folder is made up: without a named socket and without a known home, the host does
    // not start.
    let Some(path) = socket_path.or_else(|| env.cf_home().map(|home| home.join("host.sock")))
    else {
        return ExitCode::FAILURE;
    };

    let server = HostServer::new(path);
    match server.run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}
