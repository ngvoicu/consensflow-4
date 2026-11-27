use std::path::PathBuf;
use std::process::ExitCode;

use cf_host::HostServer;

#[tokio::main]
async fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let mut socket_path: Option<PathBuf> = None;
    while let Some(arg) = args.next() {
        if arg == "--socket" {
            socket_path = args.next().map(PathBuf::from);
        }
    }
    let path = socket_path.unwrap_or_else(|| {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/tmp"));
        home.join(".consensflow4").join("host.sock")
    });

    let server = HostServer::new(path);
    match server.run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}
